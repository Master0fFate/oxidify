use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::sync::{Notify, oneshot};

use crate::settings::ProxySetting;

const CLEANUP_ERROR: &str = "Could not remove the temporary Spotify sign-in profile.";
const PROFILE_ERROR: &str = "Could not secure the temporary Spotify sign-in profile.";
const REPLY_GRACE: Duration = Duration::from_secs(2);

pub enum Outcome {
    Cookie(String),
    Cancelled,
    Failed(String),
}

enum AttemptOutcome {
    Cookie(String),
    Cancelled,
    Failed(String),
    #[cfg(windows)]
    ProfileFailed(windows_profile::Failure),
}

impl AttemptOutcome {
    fn finish(self, cleaned: bool, empty_cleanup: bool) -> Outcome {
        match (self, cleaned) {
            (Self::Cookie(cookie), true) => Outcome::Cookie(cookie),
            (Self::Cancelled, true) => Outcome::Cancelled,
            (Self::Failed(error), true) => Outcome::Failed(error),
            (Self::Failed(error), false) if empty_cleanup => {
                Outcome::Failed(format!("{error} {CLEANUP_ERROR}"))
            }
            #[cfg(windows)]
            (Self::ProfileFailed(failure), true) => Outcome::Failed(failure.message()),
            #[cfg(windows)]
            (Self::ProfileFailed(failure), false) => {
                Outcome::Failed(format!("{} {CLEANUP_ERROR}", failure.message()))
            }
            _ => Outcome::Failed(CLEANUP_ERROR.into()),
        }
    }
}

#[derive(Deserialize, Serialize)]
enum Proxy {
    Off,
    System,
    Http { host: String, port: u16 },
    Socks5 { host: String, port: u16 },
}

#[derive(Deserialize, Serialize)]
enum Reply {
    #[cfg(windows)]
    BrowserStarting,
    #[cfg(windows)]
    Browser(usize),
    #[cfg(windows)]
    ProfileFailed(windows_profile::HelperFailure),
    Cookie(String),
    Cancelled,
    Failed(String),
}

fn proxy_config(setting: ProxySetting) -> Result<Proxy, String> {
    match setting {
        ProxySetting::Off => {
            Err("The sign-in webview cannot reliably disable the system proxy.".into())
        }
        ProxySetting::System => Ok(Proxy::System),
        ProxySetting::Manual {
            address,
            username,
            password,
        } => {
            if !username.is_empty() || !password.is_empty() {
                return Err("The sign-in webview does not support authenticated proxies.".into());
            }
            let url = url::Url::parse(&address).map_err(|_| "Invalid proxy address.")?;
            if !matches!(url.scheme(), "http" | "socks5")
                || !url.username().is_empty()
                || url.password().is_some()
                || !matches!(url.path(), "" | "/")
                || url.query().is_some()
                || url.fragment().is_some()
            {
                return Err("Invalid proxy address.".into());
            }
            let host = url.host_str().ok_or("Invalid proxy address.")?;
            let host = match url::Host::parse(host).map_err(|_| "Invalid proxy address.")? {
                url::Host::Ipv6(address) => format!("[{address}]"),
                url::Host::Ipv4(address) => address.to_string(),
                url::Host::Domain(host)
                    if host.bytes().all(|byte| {
                        byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-')
                    }) =>
                {
                    host
                }
                _ => return Err("Invalid proxy address.".into()),
            };
            let port = url
                .port_or_known_default()
                .filter(|port| *port != 0)
                .ok_or("Invalid proxy address.")?;
            Ok(if url.scheme() == "http" {
                Proxy::Http { host, port }
            } else {
                Proxy::Socks5 { host, port }
            })
        }
    }
}

#[derive(Default)]
struct Attempt {
    cancel: Notify,
    profile: Mutex<Option<Profile>>,
}

#[cfg(windows)]
type AttemptKey = windows_profile::FileId;
#[cfg(not(windows))]
type AttemptKey = PathBuf;

static ATTEMPTS: LazyLock<Mutex<HashMap<AttemptKey, Arc<Attempt>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

struct ProfilePath {
    path: PathBuf,
    #[cfg(windows)]
    location: Arc<windows_profile::Location>,
}

impl ProfilePath {
    fn key(&self) -> AttemptKey {
        #[cfg(windows)]
        {
            self.location.id
        }
        #[cfg(not(windows))]
        {
            self.path.clone()
        }
    }
}

fn profile_name(path: &Path) -> io::Result<&str> {
    let invalid = || io::Error::from(io::ErrorKind::InvalidInput);
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(invalid)?;
    let (prefix, suffix) = name
        .split_at_checked(".spotify-import-".len())
        .ok_or_else(invalid)?;
    #[cfg(windows)]
    let valid_prefix = prefix.eq_ignore_ascii_case(".spotify-import-");
    #[cfg(not(windows))]
    let valid_prefix = prefix == ".spotify-import-";
    if !valid_prefix
        || suffix.len() != 6
        || !suffix.bytes().all(|byte| byte.is_ascii_alphanumeric())
    {
        return Err(invalid());
    }
    Ok(name)
}

#[cfg(windows)]
fn profile_path(path: &Path) -> io::Result<ProfilePath> {
    windows_profile::locate(path, &crate::paths::AppDirs::discover().credentials_dir())
}

#[cfg(not(windows))]
fn profile_path(path: &Path) -> io::Result<ProfilePath> {
    let invalid = || io::Error::from(io::ErrorKind::InvalidInput);
    let name = profile_name(path)?;
    let parent = path.parent().ok_or_else(invalid)?;
    let credentials = crate::paths::AppDirs::discover().credentials_dir();
    let metadata = fs::symlink_metadata(&credentials)?;
    if !real_directory(&metadata) {
        return Err(invalid());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if metadata.uid() != unsafe { libc::geteuid() } || metadata.mode() & 0o022 != 0 {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
    }
    let canonical = credentials.canonicalize()?;
    if parent != credentials && parent != canonical {
        return Err(invalid());
    }
    Ok(ProfilePath {
        path: canonical.join(name),
    })
}

fn real_directory(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return false;
        }
    }
    metadata.file_type().is_dir()
}

struct Profile {
    path: PathBuf,
    #[cfg(not(windows))]
    removable: bool,
    #[cfg(windows)]
    browser: windows_profile::Browser,
    #[cfg(unix)]
    directory: fs::File,
    #[cfg(windows)]
    directory: windows_profile::Directory,
}

impl Profile {
    fn open(path: &ProfilePath) -> io::Result<Self> {
        #[cfg(unix)]
        {
            let path = path.path.clone();
            use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
            if !real_directory(&fs::symlink_metadata(&path)?)
                || fs::read_dir(&path)?.next().is_some()
            {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            let directory = fs::OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
                .open(&path)?;
            if directory.metadata()?.uid() != unsafe { libc::geteuid() } {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            directory.set_permissions(fs::Permissions::from_mode(0o700))?;
            Ok(Self {
                path,
                removable: true,
                directory,
            })
        }
        #[cfg(windows)]
        {
            let directory = windows_profile::Directory::secure(path)?;
            Ok(Self {
                path: path.path.clone(),
                browser: windows_profile::Browser::new(),
                directory,
            })
        }
        #[cfg(not(any(unix, windows)))]
        {
            Err(io::ErrorKind::Unsupported.into())
        }
    }

    fn remove(&mut self) -> io::Result<()> {
        #[cfg(not(windows))]
        if !self.removable {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let actual = fs::symlink_metadata(&self.path)?;
            let expected = self.directory.metadata()?;
            if !real_directory(&actual)
                || (actual.dev(), actual.ino()) != (expected.dev(), expected.ino())
            {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            fs::remove_dir_all(&self.path)
        }
        #[cfg(windows)]
        {
            self.browser.require_stopped()?;
            self.directory.remove()
        }
        #[cfg(not(any(unix, windows)))]
        {
            remove_empty(&self.path)
        }
    }
}

#[cfg(windows)]
mod windows_profile {
    use super::{Arc, Path, PathBuf, ProfilePath, fs, io, profile_name, real_directory};
    use serde::{Deserialize, Serialize};
    use std::ffi::OsString;
    use std::mem::{offset_of, size_of, size_of_val};
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::path::{Component, Prefix};
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::Foundation::{
        DuplicateHandle, ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, ERROR_SUCCESS, GENERIC_ALL,
        GENERIC_WRITE, HANDLE, LocalFree,
    };
    use windows_sys::Win32::Security::Authorization::{
        GetSecurityInfo, SE_FILE_OBJECT, SetSecurityInfo,
    };
    use windows_sys::Win32::Security::{
        ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, ACL_REVISION, AddAccessAllowedAceEx,
        CONTAINER_INHERIT_ACE, CreateWellKnownSid, DACL_SECURITY_INFORMATION, EqualSid, GetAce,
        GetLengthSid, GetSecurityDescriptorControl, GetTokenInformation, INHERIT_ONLY_ACE,
        INHERITED_ACE, InitializeAcl, IsValidAcl, IsValidSid, IsWellKnownSid, LookupAccountNameW,
        NO_PROPAGATE_INHERIT_ACE, OBJECT_INHERIT_ACE, OWNER_SECURITY_INFORMATION,
        PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, SE_DACL_PRESENT,
        SE_DACL_PROTECTED, SECURITY_MAX_SID_SIZE, TOKEN_ELEVATION, TOKEN_QUERY, TOKEN_USER,
        TokenElevation, TokenUser, WinBuiltinAdministratorsSid, WinCreatorOwnerRightsSid,
        WinLocalSystemSid,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        DELETE, FILE_ADD_SUBDIRECTORY, FILE_ALL_ACCESS, FILE_ATTRIBUTE_DIRECTORY,
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_DELETE_CHILD, FILE_DISPOSITION_FLAG_DELETE,
        FILE_DISPOSITION_FLAG_POSIX_SEMANTICS, FILE_DISPOSITION_INFO_EX,
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_ID_INFO,
        FILE_LIST_DIRECTORY, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ,
        FILE_SHARE_WRITE, FILE_WRITE_ATTRIBUTES, FILE_WRITE_DATA, FILE_WRITE_EA,
        FileDispositionInfoEx, FileIdInfo, GetFileInformationByHandleEx, GetFinalPathNameByHandleW,
        GetVolumeInformationByHandleW, READ_CONTROL, SetFileInformationByHandle, VOLUME_NAME_GUID,
        WRITE_DAC, WRITE_OWNER,
    };
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, IsProcessInJob,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_BASIC_ACCOUNTING_INFORMATION,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectBasicAccountingInformation,
        JobObjectExtendedLimitInformation, QueryInformationJobObject, SetInformationJobObject,
        TerminateJobObject,
    };
    use windows_sys::Win32::System::Registry::{
        HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_QUERY_VALUE, KEY_WOW64_32KEY, KEY_WOW64_64KEY,
        RegCloseKey, RegOpenKeyExW, RegQueryInfoKeyW,
    };
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    pub(super) const USER_DATA_FOLDER: &str = "WEBVIEW2_USER_DATA_FOLDER";
    const DIRECTORY_SHARE: u32 = FILE_SHARE_READ | FILE_SHARE_WRITE;
    const INHERITANCE: u32 = OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE;
    const ALLOWED_ACE_TYPE: u8 = 0;
    const SID_OFFSET: usize = offset_of!(ACCESS_ALLOWED_ACE, SidStart);

    #[derive(Clone, Copy, Debug, Deserialize, Serialize)]
    enum Scope {
        VolumeRoot,
        AliasVolumeRoot,
        Credentials,
        Ancestor(u16),
        ParentAlias,
        AliasAncestor(u16),
        Profile,
    }

    impl std::fmt::Display for Scope {
        fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            match self {
                Self::VolumeRoot => out.write_str("volume-root"),
                Self::AliasVolumeRoot => out.write_str("alias-volume-root"),
                Self::Credentials => out.write_str("credentials-directory"),
                Self::Ancestor(depth) => write!(out, "ancestor depth={depth}"),
                Self::ParentAlias => out.write_str("parent-alias"),
                Self::AliasAncestor(depth) => write!(out, "alias-ancestor depth={depth}"),
                Self::Profile => out.write_str("profile-directory"),
            }
        }
    }

    macro_rules! diagnostic_labels {
        ($name:ident { $($variant:ident => $label:literal),+ $(,)? }) => {
            #[derive(Clone, Copy, Debug, Deserialize, Serialize)]
            enum $name {
                $(#[serde(rename = $label)] $variant),+
            }

            impl std::fmt::Display for $name {
                fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                    out.write_str(match self {
                        $(Self::$variant => $label),+
                    })
                }
            }
        };
    }

    diagnostic_labels!(ReadOp {
        Io => "io",
        VolumeInformation => "volume-information",
        FinalVolumePath => "final-volume-path",
        FinalPath => "final-path",
        DirectoryOpen => "directory-open",
        DirectoryMetadata => "directory-metadata",
        DirectoryList => "directory-list",
        DirectoryEntry => "directory-entry",
        DirectoryIdentity => "directory-identity",
        ProcessToken => "process-token",
        TokenElevation => "token-elevation",
        WebviewPolicyValues => "webview-policy-values",
        WebviewPolicyKey => "webview-policy-key",
        TokenIdentity => "token-identity",
        TrustedPrincipals => "trusted-principals",
        SecurityDescriptor => "security-descriptor",
        DescriptorControl => "descriptor-control",
        ServicingPrincipal => "servicing-principal",
        AclEntry => "acl-entry",
    });

    diagnostic_labels!(WriteOp {
        Initialize => "initialize-profile-dacl",
        Build => "build-profile-dacl",
        Set => "set-profile-dacl",
    });

    diagnostic_labels!(Policy {
        ProfileParentMissing => "profile-parent-missing",
        ProfileNameMissing => "profile-name-missing",
        CredentialsHandleMissing => "credentials-handle-missing",
        AliasHandleMissing => "alias-handle-missing",
        ParentAliasMismatch => "parent-alias-mismatch",
        InvalidProfileName => "invalid-profile-name",
        ResolvedParentMismatch => "resolved-parent-mismatch",
        ProfilePinMissing => "profile-pin-missing",
        ProfileIdentityMismatch => "profile-identity-mismatch",
        WebviewEnvironmentMismatch => "webview-environment-mismatch",
        InvalidComponent => "invalid-component",
        NonAbsoluteDirectory => "non-absolute-directory",
        NetworkPath => "network-path",
        UnsupportedVolumePrefix => "unsupported-volume-prefix",
        UnresolvedVolumeRoot => "unresolved-volume-root",
        UnsupportedFilesystem => "unsupported-filesystem",
        ReparsePoint => "reparse-point",
        NotDirectory => "not-directory",
        ProfileNotEmpty => "profile-not-empty",
        ElevatedProcess => "elevated-process",
        WebviewPolicyPresent => "webview-policy-present",
        InvalidTokenIdentity => "invalid-token-identity",
        InvalidOwner => "invalid-owner",
        UntrustedRootOwner => "untrusted-root-owner",
        UntrustedDirectoryOwner => "untrusted-directory-owner",
        DaclMissingOrInvalid => "dacl-missing-or-invalid",
        AclEntryMissing => "acl-entry-missing",
        UnsupportedAclEntry => "unsupported-acl-entry",
        InvalidAclEntryLength => "invalid-acl-entry-length",
        UntrustedDirectoryWriteAccess => "untrusted-directory-write-access",
        ProfileOwnerMismatch => "profile-owner-mismatch",
        FreshDaclAlreadyProtected => "fresh-dacl-already-protected",
        PrivateDaclNotProtected => "private-dacl-not-protected",
        UnexpectedPrivateAclEntryCount => "unexpected-private-acl-entry-count",
        UnexpectedPrivateAclEntryShape => "unexpected-private-acl-entry-shape",
        UnexpectedPrivateAclAccess => "unexpected-private-acl-access",
        PrivateAclPrincipalMismatch => "private-acl-principal-mismatch",
    });

    #[derive(Clone, Copy, Debug, Deserialize, Serialize)]
    enum Cause {
        Read(ReadOp, Option<i32>),
        Write(WriteOp, Option<i32>),
        Policy(Policy),
    }

    #[derive(Clone, Copy, Debug, Deserialize, Serialize)]
    #[serde(deny_unknown_fields)]
    pub(super) struct Detail {
        scope: Option<Scope>,
        cause: Cause,
    }

    impl Detail {
        pub(super) fn from_io(error: &io::Error) -> Self {
            error
                .get_ref()
                .and_then(|source| source.downcast_ref::<Self>())
                .copied()
                .unwrap_or(Self {
                    scope: None,
                    cause: Cause::Read(ReadOp::Io, error.raw_os_error()),
                })
        }
    }

    impl std::fmt::Display for Detail {
        fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            if let Some(scope) = self.scope {
                write!(out, "scope={scope} ")?;
            }
            let code = match self.cause {
                Cause::Read(operation, code) => {
                    write!(out, "read={operation}")?;
                    code
                }
                Cause::Write(operation, code) => {
                    write!(out, "write={operation}")?;
                    code
                }
                Cause::Policy(reason) => return write!(out, "policy={reason}"),
            };
            if let Some(code) = code {
                write!(out, " win32={code}")?;
            }
            Ok(())
        }
    }

    impl std::error::Error for Detail {}

    fn detail(cause: Cause) -> io::Error {
        io::Error::other(Detail { scope: None, cause })
    }

    fn read(operation: ReadOp) -> impl FnOnce(io::Error) -> io::Error {
        move |error| detail(Cause::Read(operation, error.raw_os_error()))
    }

    fn write(operation: WriteOp) -> impl FnOnce(io::Error) -> io::Error {
        move |error| detail(Cause::Write(operation, error.raw_os_error()))
    }

    fn reject(reason: Policy) -> io::Error {
        detail(Cause::Policy(reason))
    }

    fn at(scope: Scope) -> impl FnOnce(io::Error) -> io::Error {
        move |error| {
            let mut value = Detail::from_io(&error);
            value.scope = Some(scope);
            io::Error::other(value)
        }
    }

    #[derive(Deserialize, Serialize)]
    pub(super) enum HelperFailure {
        Location(Detail),
        Verify(Detail),
    }

    pub(super) enum Failure {
        Location(Detail),
        Prepare(Detail),
        Verify(Detail),
        Helper(HelperFailure),
    }

    impl Failure {
        pub(super) fn message(&self) -> String {
            let (stage, actor, detail) = match self {
                Self::Location(detail) => ("WSP-location", "parent", detail),
                Self::Prepare(detail) => ("WSP-profile-prepare", "parent", detail),
                Self::Verify(detail) => ("WSP-profile-verify", "parent", detail),
                Self::Helper(HelperFailure::Location(detail)) => ("WSP-location", "helper", detail),
                Self::Helper(HelperFailure::Verify(detail)) => {
                    ("WSP-child-verify", "helper", detail)
                }
            };
            format!("{} [{stage} actor={actor} {detail}]", super::PROFILE_ERROR)
        }
    }

    pub(super) fn message(code: &'static str) -> String {
        format!("{} [{code}]", super::PROFILE_ERROR)
    }

    #[derive(PartialEq, Eq)]
    enum Launch {
        NotStarted,
        Unverified,
        Contained,
    }

    pub(super) struct Browser {
        job: Option<Job>,
        launch: Launch,
    }

    impl Browser {
        pub(super) fn new() -> Self {
            Self {
                job: None,
                launch: Launch::NotStarted,
            }
        }

        pub(super) fn attach(&mut self, child: HANDLE) -> io::Result<()> {
            let job = Job::new()?;
            win_bool(unsafe { AssignProcessToJobObject(job.0.as_raw_handle(), child) })?;
            self.job = Some(job);
            Ok(())
        }

        pub(super) fn starting(&mut self) {
            self.launch = Launch::Unverified;
        }

        pub(super) fn verify(&mut self, child: HANDLE, reported: usize) -> io::Result<()> {
            let job = self.job.as_ref().ok_or_else(denied)?;
            let mut process = null_mut();
            win_bool(unsafe {
                DuplicateHandle(
                    child,
                    reported as HANDLE,
                    GetCurrentProcess(),
                    &mut process,
                    PROCESS_QUERY_LIMITED_INFORMATION,
                    0,
                    0,
                )
            })?;
            let process = unsafe { OwnedHandle::from_raw_handle(process) };
            let mut member = 0;
            win_bool(unsafe {
                IsProcessInJob(process.as_raw_handle(), job.0.as_raw_handle(), &mut member)
            })?;
            if member == 0 {
                return Err(denied());
            }
            self.launch = Launch::Contained;
            Ok(())
        }

        pub(super) fn retryable(&self) -> bool {
            self.launch != Launch::Unverified
        }

        pub(super) fn require_stopped(&self) -> io::Result<()> {
            if !self.retryable() {
                return Err(denied());
            }
            if let Some(job) = &self.job
                && !job.empty()?
            {
                return Err(io::ErrorKind::WouldBlock.into());
            }
            Ok(())
        }

        pub(super) async fn drain(&self) -> bool {
            let Some(job) = &self.job else {
                return true;
            };
            if job.wait_empty(std::time::Duration::from_secs(1)).await {
                return true;
            }
            unsafe { TerminateJobObject(job.0.as_raw_handle(), 1) };
            job.wait_empty(std::time::Duration::from_secs(3)).await
        }
    }

    struct Job(OwnedHandle);

    impl Job {
        fn new() -> io::Result<Self> {
            let handle = unsafe { CreateJobObjectW(null(), null()) };
            if handle.is_null() {
                return Err(io::Error::last_os_error());
            }
            let job = Self(unsafe { OwnedHandle::from_raw_handle(handle) });
            let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            win_bool(unsafe {
                SetInformationJobObject(
                    job.0.as_raw_handle(),
                    JobObjectExtendedLimitInformation,
                    (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                    size_of_val(&limits) as u32,
                )
            })?;
            Ok(job)
        }

        fn empty(&self) -> io::Result<bool> {
            let mut accounting = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
            win_bool(unsafe {
                QueryInformationJobObject(
                    self.0.as_raw_handle(),
                    JobObjectBasicAccountingInformation,
                    (&mut accounting as *mut JOBOBJECT_BASIC_ACCOUNTING_INFORMATION).cast(),
                    size_of_val(&accounting) as u32,
                    null_mut(),
                )
            })?;
            Ok(accounting.ActiveProcesses == 0)
        }

        async fn wait_empty(&self, grace: std::time::Duration) -> bool {
            tokio::time::timeout(grace, async {
                loop {
                    match self.empty() {
                        Ok(true) => return true,
                        Err(_) => return false,
                        Ok(false) => tokio::time::sleep(std::time::Duration::from_millis(40)).await,
                    }
                }
            })
            .await
            .unwrap_or(false)
        }
    }

    pub(super) type FileId = (u64, [u8; 16]);

    pub(super) fn browser_process(pid: u32) -> io::Result<OwnedHandle> {
        let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if process.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(unsafe { OwnedHandle::from_raw_handle(process) })
    }

    pub(super) struct Location {
        disk_path: PathBuf,
        _ancestors: Vec<fs::File>,
        probe: fs::File,
        pub(super) id: FileId,
    }

    pub(super) fn locate(path: &Path, credentials: &Path) -> io::Result<ProfilePath> {
        let parent = path
            .parent()
            .ok_or_else(|| reject(Policy::ProfileParentMissing))?;
        let name = path
            .file_name()
            .ok_or_else(|| reject(Policy::ProfileNameMissing))?;
        check_component(name).map_err(at(Scope::Profile))?;
        let mut ancestors = pin_ancestors(credentials, false)?;
        let credentials_handle = ancestors
            .last()
            .ok_or_else(|| reject(Policy::CredentialsHandleMissing))?;
        let id = file_id(credentials_handle).map_err(at(Scope::Credentials))?;
        let checked_parent = final_path(credentials_handle).map_err(at(Scope::Credentials))?;
        let disk_parent = final_path_with_flags(credentials_handle, VOLUME_NAME_GUID)
            .map_err(at(Scope::Credentials))?;
        if parent != credentials && parent != checked_parent {
            let alias = pin_ancestors(parent, true)?;
            let handle = alias
                .last()
                .ok_or_else(|| reject(Policy::AliasHandleMissing))?;
            if file_id(handle).map_err(at(Scope::ParentAlias))? != id {
                return Err(reject(Policy::ParentAliasMismatch));
            }
            ancestors.extend(alias);
        }
        let probe = open_directory(
            &disk_parent.join(name),
            READ_CONTROL,
            DIRECTORY_SHARE | FILE_SHARE_DELETE,
        )
        .map_err(at(Scope::Profile))?;
        let path = final_path(&probe).map_err(at(Scope::Profile))?;
        let disk_path =
            final_path_with_flags(&probe, VOLUME_NAME_GUID).map_err(at(Scope::Profile))?;
        profile_name(&path).map_err(|_| reject(Policy::InvalidProfileName))?;
        if path.parent() != Some(checked_parent.as_path())
            || disk_path.parent() != Some(disk_parent.as_path())
        {
            return Err(reject(Policy::ResolvedParentMismatch));
        }
        let id = file_id(&probe).map_err(at(Scope::Profile))?;
        Ok(ProfilePath {
            path,
            location: Arc::new(Location {
                disk_path,
                _ancestors: ancestors,
                probe,
                id,
            }),
        })
    }

    pub(super) struct Directory {
        location: Arc<Location>,
        pin: Option<fs::File>,
    }

    impl Directory {
        pub(super) fn secure(profile: &ProfilePath) -> io::Result<Self> {
            require_unelevated()?;
            let path = &profile.location.disk_path;
            let setup = open_delete(profile, WRITE_DAC).map_err(at(Scope::Profile))?;
            require_empty(path).map_err(at(Scope::Profile))?;
            with_user_sid(|sid| {
                Descriptor::read(&setup)
                    .and_then(|descriptor| descriptor.require_fresh(sid))
                    .map_err(at(Scope::Profile))?;
                let bytes = size_of::<ACL>() + SID_OFFSET + unsafe { GetLengthSid(sid) } as usize;
                let mut storage = vec![0u32; bytes.div_ceil(size_of::<u32>())];
                let acl = storage.as_mut_ptr().cast::<ACL>();
                win_bool(unsafe { InitializeAcl(acl, bytes as u32, ACL_REVISION) })
                    .map_err(write(WriteOp::Initialize))?;
                win_bool(unsafe {
                    AddAccessAllowedAceEx(acl, ACL_REVISION, INHERITANCE, FILE_ALL_ACCESS, sid)
                })
                .map_err(write(WriteOp::Build))?;
                win_status(unsafe {
                    SetSecurityInfo(
                        setup.as_raw_handle(),
                        SE_FILE_OBJECT,
                        DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                        null_mut(),
                        null_mut(),
                        acl,
                        null(),
                    )
                })
                .map_err(write(WriteOp::Set))
            })?;
            Ok(Self {
                location: Arc::clone(&profile.location),
                pin: Some(setup),
            })
        }

        pub(super) fn verify_private(&self) -> io::Result<()> {
            let directory = self
                .pin
                .as_ref()
                .ok_or_else(|| reject(Policy::ProfilePinMissing))?;
            with_user_sid(|sid| {
                Descriptor::read(directory)
                    .and_then(|descriptor| descriptor.require_private(sid))
                    .map_err(at(Scope::Profile))
            })?;
            require_empty(&self.location.disk_path).map_err(at(Scope::Profile))
        }

        pub(super) fn remove(&mut self) -> io::Result<()> {
            let path = &self.location.disk_path;
            if let Some(directory) = &self.pin {
                let current = open_directory(path, 0, DIRECTORY_SHARE | FILE_SHARE_DELETE)?;
                if file_id(&current)? != self.location.id {
                    return Err(denied());
                }
                drop(current);
                with_user_sid(|sid| Descriptor::read(directory)?.require_private(sid))?;
                clear_directory(path)?;
                mark_deleted(directory)?;
                drop(self.pin.take());
            }
            require_unlinked(path)
        }
    }

    fn open_delete(profile: &ProfilePath, extra_access: u32) -> io::Result<fs::File> {
        let directory = open_directory(
            &profile.location.disk_path,
            READ_CONTROL | DELETE | extra_access,
            DIRECTORY_SHARE,
        )?;
        if file_id(&directory)? != profile.location.id {
            return Err(reject(Policy::ProfileIdentityMismatch));
        }
        Ok(directory)
    }

    pub(super) fn verify(profile: &ProfilePath) -> io::Result<()> {
        if std::env::var_os(USER_DATA_FOLDER).as_deref() != Some(profile.path.as_os_str()) {
            return Err(reject(Policy::WebviewEnvironmentMismatch));
        }
        require_unelevated()?;
        reject_webview_policies()?;
        with_user_sid(|sid| {
            Descriptor::read(&profile.location.probe)
                .and_then(|descriptor| descriptor.require_private(sid))
                .map_err(at(Scope::Profile))
        })?;
        require_empty(&profile.location.disk_path).map_err(at(Scope::Profile))
    }

    pub(super) fn remove_empty(profile: &ProfilePath) -> io::Result<()> {
        let directory = open_delete(profile, 0)?;
        with_user_sid(|sid| Descriptor::read(&directory)?.require_fresh(sid))?;
        let path = &profile.location.disk_path;
        require_empty(path)?;
        mark_deleted(&directory)?;
        drop(directory);
        require_unlinked(path)
    }

    fn denied() -> io::Error {
        io::ErrorKind::PermissionDenied.into()
    }

    fn win_bool(success: i32) -> io::Result<()> {
        if success == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    }

    fn win_status(status: u32) -> io::Result<()> {
        if status != ERROR_SUCCESS {
            Err(io::Error::from_raw_os_error(status as i32))
        } else {
            Ok(())
        }
    }

    fn check_component(name: &std::ffi::OsStr) -> io::Result<()> {
        if name
            .encode_wide()
            .any(|unit| matches!(unit, 0 | 47 | 58 | 92))
        {
            return Err(reject(Policy::InvalidComponent));
        }
        Ok(())
    }

    fn pin_ancestors(path: &Path, alias: bool) -> io::Result<Vec<fs::File>> {
        let root_scope = if alias {
            Scope::AliasVolumeRoot
        } else {
            Scope::VolumeRoot
        };
        let mut components = path.components();
        let Some(Component::Prefix(prefix)) = components.next() else {
            return Err(at(root_scope)(reject(Policy::NonAbsoluteDirectory)));
        };
        if !matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))
            || components.next() != Some(Component::RootDir)
        {
            let reason = match prefix.kind() {
                Prefix::UNC(..) | Prefix::VerbatimUNC(..) => Policy::NetworkPath,
                Prefix::Disk(_) | Prefix::VerbatimDisk(_) => Policy::NonAbsoluteDirectory,
                _ => Policy::UnsupportedVolumePrefix,
            };
            return Err(at(root_scope)(reject(reason)));
        }
        let mut absolute = PathBuf::from(prefix.as_os_str());
        absolute.push(r"\");
        let root =
            open_directory(&absolute, READ_CONTROL, DIRECTORY_SHARE).map_err(at(root_scope))?;
        let volume = final_path_with_flags(&root, VOLUME_NAME_GUID).map_err(at(root_scope))?;
        if !volume
            .as_os_str()
            .to_str()
            .is_some_and(|path| path.starts_with(r"\\?\Volume{") && path.ends_with("}\\"))
        {
            return Err(at(root_scope)(reject(Policy::UnresolvedVolumeRoot)));
        }
        let mut fs_name = [0u16; 16];
        win_bool(unsafe {
            GetVolumeInformationByHandleW(
                root.as_raw_handle(),
                null_mut(),
                0,
                null_mut(),
                null_mut(),
                null_mut(),
                fs_name.as_mut_ptr(),
                fs_name.len() as u32,
            )
        })
        .map_err(read(ReadOp::VolumeInformation))
        .map_err(at(root_scope))?;
        if fs_name[..5] != [78, 84, 70, 83, 0] {
            return Err(at(root_scope)(reject(Policy::UnsupportedFilesystem)));
        }
        with_user_sid(|sid| {
            let trusted = TrustedSids::new(sid)?;
            let mut components = components.peekable();
            let root_descriptor = Descriptor::read(&root).map_err(at(root_scope))?;
            if !trusted.contains(root_descriptor.owner) {
                root_descriptor
                    .require_servicing_owner()
                    .map_err(at(root_scope))?;
            }
            root_descriptor
                .require_trusted_dacl(&trusted, components.peek().is_none(), false)
                .map_err(at(root_scope))?;
            let mut handles = vec![root];
            let mut absolute = volume;
            while let Some(component) = components.next() {
                let parent = components.peek().is_none();
                let depth = u16::try_from(handles.len()).unwrap_or(u16::MAX);
                let scope = match (alias, parent) {
                    (false, true) => Scope::Credentials,
                    (false, false) => Scope::Ancestor(depth),
                    (true, true) => Scope::ParentAlias,
                    (true, false) => Scope::AliasAncestor(depth),
                };
                let Component::Normal(name) = component else {
                    return Err(at(scope)(reject(Policy::InvalidComponent)));
                };
                check_component(name).map_err(at(scope))?;
                absolute.push(name);
                let handle =
                    open_directory(&absolute, READ_CONTROL, DIRECTORY_SHARE).map_err(at(scope))?;
                Descriptor::read(&handle)
                    .and_then(|descriptor| descriptor.require_trusted(&trusted, parent))
                    .map_err(at(scope))?;
                handles.push(handle);
            }
            Ok(handles)
        })
    }

    fn final_path(file: &fs::File) -> io::Result<PathBuf> {
        final_path_with_flags(file, 0)
    }

    fn final_path_with_flags(file: &fs::File, flags: u32) -> io::Result<PathBuf> {
        let mut name = vec![0u16; 512];
        loop {
            let length = unsafe {
                GetFinalPathNameByHandleW(
                    file.as_raw_handle(),
                    name.as_mut_ptr(),
                    name.len() as u32,
                    flags,
                )
            } as usize;
            if length == 0 {
                let operation = if flags == VOLUME_NAME_GUID {
                    ReadOp::FinalVolumePath
                } else {
                    ReadOp::FinalPath
                };
                return Err(read(operation)(io::Error::last_os_error()));
            }
            if length < name.len() {
                return Ok(PathBuf::from(OsString::from_wide(&name[..length])));
            }
            name.resize(length + 1, 0);
        }
    }

    fn open_directory(path: &Path, access: u32, share: u32) -> io::Result<fs::File> {
        let directory = fs::OpenOptions::new()
            .access_mode(FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES | access)
            .share_mode(share)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)
            .map_err(read(ReadOp::DirectoryOpen))?;
        let metadata = directory
            .metadata()
            .map_err(read(ReadOp::DirectoryMetadata))?;
        if !real_directory(&metadata) {
            return Err(reject(
                if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                    Policy::ReparsePoint
                } else {
                    Policy::NotDirectory
                },
            ));
        }
        Ok(directory)
    }

    fn require_empty(path: &Path) -> io::Result<()> {
        if fs::read_dir(path)
            .map_err(read(ReadOp::DirectoryList))?
            .next()
            .transpose()
            .map_err(read(ReadOp::DirectoryEntry))?
            .is_some()
        {
            return Err(reject(Policy::ProfileNotEmpty));
        }
        Ok(())
    }

    fn file_id(file: &fs::File) -> io::Result<FileId> {
        let mut info = FILE_ID_INFO::default();
        win_bool(unsafe {
            GetFileInformationByHandleEx(
                file.as_raw_handle(),
                FileIdInfo,
                (&mut info as *mut FILE_ID_INFO).cast(),
                size_of::<FILE_ID_INFO>() as u32,
            )
        })
        .map_err(read(ReadOp::DirectoryIdentity))?;
        Ok((info.VolumeSerialNumber, info.FileId.Identifier))
    }

    fn clear_directory(path: &Path) -> io::Result<()> {
        for entry in fs::read_dir(path)? {
            let entry = entry?;
            let metadata = entry.metadata()?;
            let path = entry.path();
            if real_directory(&metadata) {
                fs::remove_dir_all(path)?;
            } else if metadata.file_attributes() & FILE_ATTRIBUTE_DIRECTORY != 0 {
                fs::remove_dir(path)?;
            } else {
                fs::remove_file(path)?;
            }
        }
        Ok(())
    }

    fn mark_deleted(file: &fs::File) -> io::Result<()> {
        let info = FILE_DISPOSITION_INFO_EX {
            Flags: FILE_DISPOSITION_FLAG_DELETE | FILE_DISPOSITION_FLAG_POSIX_SEMANTICS,
        };
        win_bool(unsafe {
            SetFileInformationByHandle(
                file.as_raw_handle(),
                FileDispositionInfoEx,
                (&info as *const FILE_DISPOSITION_INFO_EX).cast(),
                size_of::<FILE_DISPOSITION_INFO_EX>() as u32,
            )
        })
    }

    fn require_unlinked(path: &Path) -> io::Result<()> {
        match fs::symlink_metadata(path) {
            Err(error) if error.raw_os_error() == Some(ERROR_FILE_NOT_FOUND as i32) => Ok(()),
            Err(error) => Err(error),
            Ok(_) => Err(denied()),
        }
    }

    fn process_token() -> io::Result<OwnedHandle> {
        let mut token: HANDLE = null_mut();
        win_bool(unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) })
            .map_err(read(ReadOp::ProcessToken))?;
        Ok(unsafe { OwnedHandle::from_raw_handle(token) })
    }

    fn require_unelevated() -> io::Result<()> {
        let token = process_token()?;
        let mut elevation = TOKEN_ELEVATION::default();
        let mut written = 0;
        win_bool(unsafe {
            GetTokenInformation(
                token.as_raw_handle(),
                TokenElevation,
                (&mut elevation as *mut TOKEN_ELEVATION).cast(),
                size_of::<TOKEN_ELEVATION>() as u32,
                &mut written,
            )
        })
        .map_err(read(ReadOp::TokenElevation))?;
        if elevation.TokenIsElevated != 0 {
            return Err(reject(Policy::ElevatedProcess));
        }
        Ok(())
    }

    fn reject_webview_policies() -> io::Result<()> {
        for path in [
            r"SOFTWARE\Policies\Microsoft\Edge\WebView2\UserDataFolder",
            r"SOFTWARE\Policies\Microsoft\Edge\WebView2\AdditionalBrowserArguments",
            r"SOFTWARE\Policies\Microsoft\Edge\WebView2\BrowserExecutableFolder",
        ] {
            let path: Vec<u16> = path.encode_utf16().chain([0]).collect();
            for hive in [HKEY_LOCAL_MACHINE, HKEY_CURRENT_USER] {
                for view in [KEY_WOW64_32KEY, KEY_WOW64_64KEY] {
                    let mut key = null_mut();
                    let status = unsafe {
                        RegOpenKeyExW(hive, path.as_ptr(), 0, KEY_QUERY_VALUE | view, &mut key)
                    };
                    match status {
                        ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND => {}
                        ERROR_SUCCESS => {
                            let mut values = 0;
                            let count = unsafe {
                                RegQueryInfoKeyW(
                                    key,
                                    null_mut(),
                                    null_mut(),
                                    null(),
                                    null_mut(),
                                    null_mut(),
                                    null_mut(),
                                    &mut values,
                                    null_mut(),
                                    null_mut(),
                                    null_mut(),
                                    null_mut(),
                                )
                            };
                            unsafe { RegCloseKey(key) };
                            win_status(count).map_err(read(ReadOp::WebviewPolicyValues))?;
                            if values != 0 {
                                return Err(reject(Policy::WebviewPolicyPresent));
                            }
                        }
                        _ => win_status(status).map_err(read(ReadOp::WebviewPolicyKey))?,
                    }
                }
            }
        }
        Ok(())
    }

    fn with_user_sid<T>(use_sid: impl FnOnce(PSID) -> io::Result<T>) -> io::Result<T> {
        let token = process_token()?;
        const WORDS: usize =
            (size_of::<TOKEN_USER>() + SECURITY_MAX_SID_SIZE as usize).div_ceil(size_of::<usize>());
        let mut storage = [0usize; WORDS];
        let mut written = 0;
        win_bool(unsafe {
            GetTokenInformation(
                token.as_raw_handle(),
                TokenUser,
                storage.as_mut_ptr().cast(),
                size_of_val(&storage) as u32,
                &mut written,
            )
        })
        .map_err(read(ReadOp::TokenIdentity))?;
        let sid = unsafe { (*storage.as_ptr().cast::<TOKEN_USER>()).User.Sid };
        if sid.is_null() || unsafe { IsValidSid(sid) } == 0 {
            return Err(reject(Policy::InvalidTokenIdentity));
        }
        use_sid(sid)
    }

    struct TrustedSids {
        user: PSID,
        system: [u32; (SECURITY_MAX_SID_SIZE as usize).div_ceil(4)],
        administrators: [u32; (SECURITY_MAX_SID_SIZE as usize).div_ceil(4)],
    }

    impl TrustedSids {
        fn new(user: PSID) -> io::Result<Self> {
            let mut sids = Self {
                user,
                system: [0; (SECURITY_MAX_SID_SIZE as usize).div_ceil(4)],
                administrators: [0; (SECURITY_MAX_SID_SIZE as usize).div_ceil(4)],
            };
            for (kind, storage) in [
                (WinLocalSystemSid, &mut sids.system),
                (WinBuiltinAdministratorsSid, &mut sids.administrators),
            ] {
                let mut bytes = size_of_val(storage) as u32;
                win_bool(unsafe {
                    CreateWellKnownSid(kind, null_mut(), storage.as_mut_ptr().cast(), &mut bytes)
                })
                .map_err(read(ReadOp::TrustedPrincipals))?;
            }
            Ok(sids)
        }

        fn contains(&self, sid: PSID) -> bool {
            if sid.is_null() || unsafe { IsValidSid(sid) } == 0 {
                return false;
            }
            [
                self.user,
                self.system.as_ptr().cast_mut().cast(),
                self.administrators.as_ptr().cast_mut().cast(),
            ]
            .into_iter()
            .any(|trusted| unsafe { EqualSid(trusted, sid) } != 0)
        }
    }

    struct Descriptor {
        buffer: PSECURITY_DESCRIPTOR,
        owner: PSID,
        dacl: *mut ACL,
    }

    impl Descriptor {
        fn read(file: &fs::File) -> io::Result<Self> {
            let mut descriptor = Self {
                buffer: null_mut(),
                owner: null_mut(),
                dacl: null_mut(),
            };
            win_status(unsafe {
                GetSecurityInfo(
                    file.as_raw_handle(),
                    SE_FILE_OBJECT,
                    OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
                    &mut descriptor.owner,
                    null_mut(),
                    &mut descriptor.dacl,
                    null_mut(),
                    &mut descriptor.buffer,
                )
            })
            .map_err(read(ReadOp::SecurityDescriptor))?;
            Ok(descriptor)
        }

        fn require_owner(&self, sid: PSID, mismatch: Policy) -> io::Result<()> {
            if self.owner.is_null() || unsafe { IsValidSid(self.owner) } == 0 {
                return Err(reject(Policy::InvalidOwner));
            }
            if unsafe { EqualSid(self.owner, sid) } == 0 {
                return Err(reject(mismatch));
            }
            Ok(())
        }

        fn is_protected(&self) -> io::Result<bool> {
            let mut control = 0;
            let mut revision = 0;
            win_bool(unsafe {
                GetSecurityDescriptorControl(self.buffer, &mut control, &mut revision)
            })
            .map_err(read(ReadOp::DescriptorControl))?;
            let required = SE_DACL_PRESENT | SE_DACL_PROTECTED;
            Ok(control & required == required)
        }

        fn require_servicing_owner(&self) -> io::Result<()> {
            let name: Vec<_> = r"NT SERVICE\TrustedInstaller"
                .encode_utf16()
                .chain([0])
                .collect();
            let mut sid = [0u32; (SECURITY_MAX_SID_SIZE as usize).div_ceil(4)];
            let mut sid_len = size_of_val(&sid) as u32;
            let mut domain = [0u16; 32];
            let mut domain_len = domain.len() as u32;
            let mut kind = 0;
            win_bool(unsafe {
                LookupAccountNameW(
                    null(),
                    name.as_ptr(),
                    sid.as_mut_ptr().cast(),
                    &mut sid_len,
                    domain.as_mut_ptr(),
                    &mut domain_len,
                    &mut kind,
                )
            })
            .map_err(read(ReadOp::ServicingPrincipal))?;
            self.require_owner(sid.as_mut_ptr().cast(), Policy::UntrustedRootOwner)
        }

        fn require_trusted(&self, trusted: &TrustedSids, parent: bool) -> io::Result<()> {
            if !trusted.contains(self.owner) {
                return Err(reject(Policy::UntrustedDirectoryOwner));
            }
            self.require_trusted_dacl(trusted, parent, true)
        }

        fn require_trusted_dacl(
            &self,
            trusted: &TrustedSids,
            parent: bool,
            allow_owner_rights: bool,
        ) -> io::Result<()> {
            if self.dacl.is_null() || unsafe { IsValidAcl(self.dacl) } == 0 {
                return Err(reject(Policy::DaclMissingOrInvalid));
            }
            let mut mutable = DELETE
                | WRITE_DAC
                | WRITE_OWNER
                | FILE_WRITE_ATTRIBUTES
                | FILE_WRITE_DATA
                | FILE_WRITE_EA
                | FILE_DELETE_CHILD
                | GENERIC_ALL
                | GENERIC_WRITE;
            if parent {
                mutable |= FILE_ADD_SUBDIRECTORY;
            }
            for index in 0..unsafe { (*self.dacl).AceCount } {
                let mut ace = null_mut();
                win_bool(unsafe { GetAce(self.dacl, u32::from(index), &mut ace) })
                    .map_err(read(ReadOp::AclEntry))?;
                if ace.is_null() {
                    return Err(reject(Policy::AclEntryMissing));
                }
                let header = unsafe { &*ace.cast::<ACE_HEADER>() };
                let flags = u32::from(header.AceFlags);
                if flags & INHERIT_ONLY_ACE != 0 || header.AceType == 1 {
                    continue;
                }
                let length = usize::from(header.AceSize);
                if header.AceType != ALLOWED_ACE_TYPE || length < SID_OFFSET + 8 {
                    return Err(reject(Policy::UnsupportedAclEntry));
                }
                let mask = unsafe { (*ace.cast::<ACCESS_ALLOWED_ACE>()).Mask };
                let sid_bytes = unsafe { ace.cast::<u8>().add(SID_OFFSET) };
                let sid_len = 8 + 4 * usize::from(unsafe { *sid_bytes.add(1) });
                if length != SID_OFFSET + sid_len {
                    return Err(reject(Policy::InvalidAclEntryLength));
                }
                let ace_sid = sid_bytes.cast();
                if mask & mutable != 0
                    && !trusted.contains(ace_sid)
                    && !(allow_owner_rights
                        && flags & !(INHERITANCE | NO_PROPAGATE_INHERIT_ACE | INHERITED_ACE) == 0
                        && self
                            .require_owner(trusted.user, Policy::UntrustedDirectoryOwner)
                            .is_ok()
                        && unsafe { IsValidSid(ace_sid) } != 0
                        && unsafe { IsWellKnownSid(ace_sid, WinCreatorOwnerRightsSid) } != 0)
                {
                    return Err(reject(Policy::UntrustedDirectoryWriteAccess));
                }
            }
            Ok(())
        }

        fn require_fresh(&self, sid: PSID) -> io::Result<()> {
            self.require_owner(sid, Policy::ProfileOwnerMismatch)?;
            if self.is_protected()? {
                return Err(reject(Policy::FreshDaclAlreadyProtected));
            }
            self.require_trusted(&TrustedSids::new(sid)?, true)
        }

        fn require_private(&self, sid: PSID) -> io::Result<()> {
            self.require_owner(sid, Policy::ProfileOwnerMismatch)?;
            if !self.is_protected()? {
                return Err(reject(Policy::PrivateDaclNotProtected));
            }
            if self.dacl.is_null() || unsafe { IsValidAcl(self.dacl) } == 0 {
                return Err(reject(Policy::DaclMissingOrInvalid));
            }
            if unsafe { (*self.dacl).AceCount } != 1 {
                return Err(reject(Policy::UnexpectedPrivateAclEntryCount));
            }
            let mut ace = null_mut();
            win_bool(unsafe { GetAce(self.dacl, 0, &mut ace) }).map_err(read(ReadOp::AclEntry))?;
            if ace.is_null() {
                return Err(reject(Policy::AclEntryMissing));
            }
            let header = unsafe { &*ace.cast::<ACE_HEADER>() };
            let sid_len = unsafe { GetLengthSid(sid) } as usize;
            if header.AceType != ALLOWED_ACE_TYPE
                || u32::from(header.AceFlags) != INHERITANCE
                || usize::from(header.AceSize) != SID_OFFSET + sid_len
            {
                return Err(reject(Policy::UnexpectedPrivateAclEntryShape));
            }
            let ace_sid = unsafe { ace.cast::<u8>().add(SID_OFFSET).cast() };
            if unsafe { (*ace.cast::<ACCESS_ALLOWED_ACE>()).Mask } != FILE_ALL_ACCESS {
                return Err(reject(Policy::UnexpectedPrivateAclAccess));
            }
            if unsafe { IsValidSid(ace_sid) } == 0
                || unsafe { GetLengthSid(ace_sid) } as usize != sid_len
                || unsafe { EqualSid(ace_sid, sid) } == 0
            {
                return Err(reject(Policy::PrivateAclPrincipalMismatch));
            }
            Ok(())
        }
    }

    impl Drop for Descriptor {
        fn drop(&mut self) {
            if !self.buffer.is_null() {
                unsafe { LocalFree(self.buffer) };
            }
        }
    }
}

#[cfg(not(windows))]
fn remove_empty(path: &Path) -> io::Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    if !real_directory(&metadata) {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if metadata.uid() != unsafe { libc::geteuid() } {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
    }
    fs::remove_dir(path)
}

fn cleanup(path: &ProfilePath, profile: &mut Option<Profile>) -> bool {
    for delay in [0, 40, 100, 250, 500, 1000] {
        if delay != 0 {
            std::thread::sleep(Duration::from_millis(delay));
        }
        #[cfg(windows)]
        let result = match profile {
            Some(profile) => profile.remove(),
            None => windows_profile::remove_empty(path),
        };
        #[cfg(not(windows))]
        let result = match profile {
            Some(profile) => profile.remove(),
            None => remove_empty(&path.path),
        };
        #[cfg(not(windows))]
        let result = result.or_else(|error| {
            if profile.is_none() && error.kind() == io::ErrorKind::NotFound {
                Ok(())
            } else {
                Err(error)
            }
        });
        if result.is_ok() {
            *profile = None;
            return true;
        }
    }
    log::warn!("{CLEANUP_ERROR}");
    false
}

fn forget_attempt(path: &AttemptKey, attempt: &Arc<Attempt>) {
    let mut attempts = ATTEMPTS.lock().unwrap_or_else(|error| error.into_inner());
    if attempts
        .get(path)
        .is_some_and(|entry| Arc::ptr_eq(entry, attempt))
    {
        attempts.remove(path);
    }
}

pub async fn sign_in(profile_dir: PathBuf, proxy: ProxySetting) -> Outcome {
    let (mut sender, receiver) = oneshot::channel();
    drop(tokio::task::spawn_blocking(move || {
        let path = match profile_path(&profile_dir) {
            Ok(path) => path,
            Err(error) => {
                #[cfg(windows)]
                let message =
                    windows_profile::Failure::Location(windows_profile::Detail::from_io(&error))
                        .message();
                #[cfg(not(windows))]
                let message = {
                    drop(error);
                    PROFILE_ERROR.into()
                };
                let _ = sender.send(Outcome::Failed(message));
                return;
            }
        };
        let key = path.key();
        let attempt = Arc::new(Attempt::default());
        {
            let mut attempts = ATTEMPTS.lock().unwrap_or_else(|error| error.into_inner());
            if attempts.contains_key(&key) {
                let _ = sender.send(Outcome::Failed(PROFILE_ERROR.into()));
                return;
            }
            attempts.insert(path.key(), Arc::clone(&attempt));
        }
        let mut profile = attempt
            .profile
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let result = if sender.is_closed() {
            AttemptOutcome::Cancelled
        } else {
            start(&mut profile, &path, proxy, &mut sender, &attempt.cancel)
        };
        let empty_cleanup = cfg!(windows) && profile.is_none();
        let cleaned = cleanup(&path, &mut profile);
        if profile.is_none() {
            forget_attempt(&key, &attempt);
        }
        #[cfg(windows)]
        let retry = profile
            .as_ref()
            .is_some_and(|profile| profile.browser.retryable());
        drop(profile);
        let _ = sender.send(result.finish(cleaned, empty_cleanup));
        #[cfg(windows)]
        if retry {
            retry_cleanup(path, attempt);
        }
    }));
    receiver
        .await
        .unwrap_or_else(|_| Outcome::Failed("The sign-in process stopped unexpectedly.".into()))
}

fn start(
    profile: &mut Option<Profile>,
    path: &ProfilePath,
    proxy: ProxySetting,
    sender: &mut oneshot::Sender<Outcome>,
    cancel: &Notify,
) -> AttemptOutcome {
    let proxy = match proxy_config(proxy) {
        Ok(proxy) => proxy,
        Err(error) => return AttemptOutcome::Failed(error),
    };
    let prepared = match Profile::open(path) {
        Ok(prepared) => profile.insert(prepared),
        #[cfg(windows)]
        Err(error) => {
            return AttemptOutcome::ProfileFailed(windows_profile::Failure::Prepare(
                windows_profile::Detail::from_io(&error),
            ));
        }
        #[cfg(not(windows))]
        Err(_) => return AttemptOutcome::Failed(PROFILE_ERROR.into()),
    };
    #[cfg(windows)]
    if let Err(error) = prepared.directory.verify_private() {
        return AttemptOutcome::ProfileFailed(windows_profile::Failure::Verify(
            windows_profile::Detail::from_io(&error),
        ));
    }
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(_) => return AttemptOutcome::Failed("Could not start the sign-in process.".into()),
    };
    let outcome = runtime.block_on(supervise(prepared, proxy, sender, cancel));
    #[cfg(windows)]
    runtime.shutdown_timeout(Duration::from_secs(1));
    outcome
}

pub async fn forget(path: &Path) {
    let path = path.to_owned();
    let _ = tokio::task::spawn_blocking(move || {
        let Ok(path) = profile_path(&path) else {
            return;
        };
        let key = path.key();
        let (attempt, fresh) = {
            use std::collections::hash_map::Entry;

            let mut attempts = ATTEMPTS.lock().unwrap_or_else(|error| error.into_inner());
            match attempts.entry(path.key()) {
                Entry::Occupied(entry) => (Arc::clone(entry.get()), false),
                Entry::Vacant(entry) => {
                    (Arc::clone(entry.insert(Arc::new(Attempt::default()))), true)
                }
            }
        };
        attempt.cancel.notify_one();
        let mut profile = attempt
            .profile
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if fresh || profile.is_some() {
            cleanup(&path, &mut profile);
        }
        if profile.is_none() {
            forget_attempt(&key, &attempt);
        }
    })
    .await;
}

#[cfg(windows)]
fn retry_cleanup(path: ProfilePath, attempt: Arc<Attempt>) {
    drop(tokio::spawn(async move {
        let path = Arc::new(path);
        for delay in [1, 2, 4, 8, 16, 32] {
            tokio::time::sleep(Duration::from_secs(delay)).await;
            let path = Arc::clone(&path);
            let attempt = Arc::clone(&attempt);
            let finished = tokio::task::spawn_blocking(move || {
                let mut profile = attempt
                    .profile
                    .lock()
                    .unwrap_or_else(|error| error.into_inner());
                if let Some(known) = profile.as_mut()
                    && known.remove().is_err()
                {
                    return false;
                }
                *profile = None;
                forget_attempt(&path.key(), &attempt);
                true
            })
            .await;
            if !matches!(finished, Ok(false)) {
                break;
            }
        }
    }));
}

async fn supervise(
    profile: &mut Profile,
    proxy: Proxy,
    sender: &mut oneshot::Sender<Outcome>,
    cancel: &Notify,
) -> AttemptOutcome {
    use std::process::Stdio;
    use tokio::io::AsyncWriteExt;

    tokio::select! {
        biased;
        _ = sender.closed() => return AttemptOutcome::Cancelled,
        _ = cancel.notified() => return AttemptOutcome::Cancelled,
        _ = std::future::ready(()) => {},
    }
    let stopped = || AttemptOutcome::Failed("The sign-in process stopped unexpectedly.".into());
    let configure = || AttemptOutcome::Failed("Could not configure sign-in.".into());
    let start_error = || AttemptOutcome::Failed("Could not start the sign-in process.".into());
    let Ok(mut input) = serde_json::to_vec(&proxy) else {
        return configure();
    };
    input.push(b'\n');
    let Ok(executable) = std::env::current_exe() else {
        return start_error();
    };
    let mut command = tokio::process::Command::new(executable);
    #[cfg(windows)]
    command
        .env(windows_profile::USER_DATA_FOLDER, &profile.path)
        .env_remove("WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS")
        .env_remove("WEBVIEW2_BROWSER_EXECUTABLE_FOLDER")
        .env_remove("WEBVIEW2_RELEASE_CHANNELS")
        .env_remove("WEBVIEW2_RELEASE_CHANNEL_PREFERENCE")
        .env_remove("WEBVIEW2_CHANNEL_SEARCH_KIND")
        .env_remove("WEBVIEW2_PIPE_FOR_SCRIPT_DEBUGGER")
        .env_remove("WEBVIEW2_WAIT_FOR_SCRIPT_DEBUGGER");
    let Ok(mut child) = command
        .arg("--login-spotify")
        .arg(&profile.path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
    else {
        return start_error();
    };
    #[cfg(windows)]
    if child
        .raw_handle()
        .is_none_or(|handle| profile.browser.attach(handle).is_err())
    {
        return AttemptOutcome::Failed(windows_profile::message("WSP-job-attach"));
    }
    let mut stdin = child.stdin.take();
    let stdout = child.stdout.take();
    let outcome = tokio::select! {
        biased;
        _ = sender.closed() => AttemptOutcome::Cancelled,
        _ = cancel.notified() => AttemptOutcome::Cancelled,
        result = async {
            let (Some(stdin), Some(mut stdout)) = (&mut stdin, stdout) else {
                return configure();
            };
            if let Err(_error) = stdin.write_all(&input).await {
                #[cfg(windows)]
                if closed_pipe(&_error)
                    && let Ok(Some(PreflightReply::ProfileFailed(failure))) =
                        tokio::time::timeout(REPLY_GRACE, read_reply(&mut stdout)).await
                {
                    return AttemptOutcome::ProfileFailed(windows_profile::Failure::Helper(failure));
                }
                return stopped();
            }
            #[cfg(windows)]
            if let Err(outcome) = check_browser(&mut profile.browser, &child, stdin, &mut stdout).await {
                return outcome;
            }
            let reply = read_reply(&mut stdout);
            tokio::pin!(reply);
            let reply = tokio::select! {
                status = child.wait() => match status {
                    Ok(status) if status.success() => tokio::time::timeout(REPLY_GRACE, &mut reply).await.ok(),
                    _ => return stopped(),
                },
                reply = &mut reply => match tokio::time::timeout(REPLY_GRACE, child.wait()).await {
                    Ok(Ok(status)) if status.success() => Some(reply),
                    _ => return stopped(),
                },
            };
            match reply.flatten() {
                Some(Reply::Cookie(cookie)) if valid_cookie(&cookie) => AttemptOutcome::Cookie(cookie),
                Some(Reply::Cancelled) => AttemptOutcome::Cancelled,
                Some(Reply::Failed(error)) => AttemptOutcome::Failed(error),
                #[cfg(windows)]
                Some(Reply::ProfileFailed(failure)) => {
                    AttemptOutcome::ProfileFailed(windows_profile::Failure::Helper(failure))
                }
                _ => AttemptOutcome::Failed("The sign-in process returned an invalid result.".into()),
            }
        } => result,
    };
    drop(stdin);
    #[cfg(windows)]
    if !profile.browser.drain().await
        || !matches!(
            tokio::time::timeout(Duration::from_secs(1), child.wait()).await,
            Ok(Ok(_))
        )
    {
        return stopped();
    }
    #[cfg(not(windows))]
    if !matches!(
        tokio::time::timeout(Duration::from_secs(1), child.wait()).await,
        Ok(Ok(_))
    ) {
        let _ = child.start_kill();
        if !matches!(
            tokio::time::timeout(Duration::from_secs(3), child.wait()).await,
            Ok(Ok(_))
        ) {
            profile.removable = false;
            return stopped();
        }
    }
    outcome
}

#[cfg(windows)]
async fn check_browser(
    browser: &mut windows_profile::Browser,
    child: &tokio::process::Child,
    stdin: &mut tokio::process::ChildStdin,
    stdout: &mut tokio::process::ChildStdout,
) -> Result<(), AttemptOutcome> {
    use tokio::io::AsyncWriteExt;

    let error = || AttemptOutcome::Failed(windows_profile::message("WSP-browser-gate"));
    let containment = || AttemptOutcome::Failed(windows_profile::message("WSP-browser-job"));
    let grace = Duration::from_secs(30);
    match tokio::time::timeout(grace, read_reply(stdout)).await {
        Ok(Some(Reply::BrowserStarting)) => {}
        Ok(Some(Reply::Failed(error))) => return Err(AttemptOutcome::Failed(error)),
        Ok(Some(Reply::ProfileFailed(failure))) => {
            return Err(AttemptOutcome::ProfileFailed(
                windows_profile::Failure::Helper(failure),
            ));
        }
        _ => return Err(error()),
    }
    browser.starting();
    stdin.write_all(b"S").await.map_err(|_| error())?;
    let process = match tokio::time::timeout(grace, read_reply(stdout)).await {
        Ok(Some(Reply::Browser(process))) => process,
        Ok(Some(Reply::Failed(error))) => return Err(AttemptOutcome::Failed(error)),
        Ok(Some(Reply::ProfileFailed(failure))) => {
            return Err(AttemptOutcome::ProfileFailed(
                windows_profile::Failure::Helper(failure),
            ));
        }
        _ => return Err(error()),
    };
    browser
        .verify(child.raw_handle().ok_or_else(containment)?, process)
        .map_err(|_| containment())?;
    stdin.write_all(b"A").await.map_err(|_| error())?;
    log::debug!("WSP-browser-ready");
    Ok(())
}

#[cfg(windows)]
#[derive(Deserialize)]
enum PreflightReply {
    ProfileFailed(windows_profile::HelperFailure),
}

#[cfg(windows)]
fn closed_pipe(error: &io::Error) -> bool {
    use windows_sys::Win32::Foundation::{ERROR_NO_DATA, ERROR_PIPE_NOT_CONNECTED};

    error.kind() == io::ErrorKind::BrokenPipe
        || error.raw_os_error().is_some_and(|code| {
            code == ERROR_NO_DATA as i32 || code == ERROR_PIPE_NOT_CONNECTED as i32
        })
}

async fn read_reply<T: serde::de::DeserializeOwned>(
    stdout: &mut tokio::process::ChildStdout,
) -> Option<T> {
    use tokio::io::AsyncReadExt;

    let len = stdout.read_u32().await.ok()? as usize;
    if len == 0 || len > 16384 {
        return None;
    }
    let mut bytes = vec![0; len];
    stdout.read_exact(&mut bytes).await.ok()?;
    serde_json::from_slice(&bytes).ok()
}

fn valid_cookie(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 4096
        && value.bytes().all(
            |byte| matches!(byte, b'!' | b'#'..=b'+' | b'-'..=b':' | b'<'..=b'[' | b']'..=b'~'),
        )
}

pub fn child_main(profile_dir: PathBuf) {
    let result = run_child(profile_dir).unwrap_or_else(Reply::Failed);
    let _ = write_reply(&result);
}

fn write_reply(reply: &Reply) -> io::Result<()> {
    use std::io::Write;

    let bytes = serde_json::to_vec(reply)?;
    let mut stdout = io::stdout().lock();
    stdout.write_all(&(bytes.len() as u32).to_be_bytes())?;
    stdout.write_all(&bytes)?;
    stdout.flush()
}

#[cfg(windows)]
fn browser_gate(reply: Reply, expected: u8) -> Result<(), String> {
    use std::io::Read;

    write_reply(&reply).map_err(|_| PROFILE_ERROR)?;
    let mut byte = [0];
    io::stdin()
        .read_exact(&mut byte)
        .map_err(|_| PROFILE_ERROR)?;
    if byte[0] != expected {
        return Err(PROFILE_ERROR.into());
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn check_macos_store(webview: &wry::WebView, require_proxy: bool) -> Result<(), String> {
    use objc2::runtime::{AnyObject, Bool};
    use wry::WebViewExtMacOS;

    let view = webview.webview();
    unsafe {
        let configuration: *mut AnyObject = objc2::msg_send![&*view, configuration];
        let store: *mut AnyObject = objc2::msg_send![configuration, websiteDataStore];
        let persistent: Bool = objc2::msg_send![store, isPersistent];
        if store.is_null() || persistent.as_bool() {
            return Err(PROFILE_ERROR.into());
        }
        if require_proxy {
            let error = || "Could not verify the manual sign-in proxy.".to_owned();
            let entry = libc::dlsym(
                libc::RTLD_DEFAULT,
                c"nw_proxy_config_get_failover_allowed".as_ptr(),
            );
            if entry.is_null() {
                return Err(error());
            }
            let allows_failover: unsafe extern "C" fn(*mut AnyObject) -> bool =
                std::mem::transmute(entry);
            let proxies: *mut AnyObject = objc2::msg_send![store, proxyConfigurations];
            let count: usize = objc2::msg_send![proxies, count];
            if count != 1 {
                return Err(error());
            }
            let proxy: *mut AnyObject = objc2::msg_send![proxies, objectAtIndex: 0usize];
            if proxy.is_null() || allows_failover(proxy) {
                return Err(error());
            }
        }
    }
    Ok(())
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn run_child(_: PathBuf) -> Result<Reply, String> {
    Err("Spotify sign-in is unavailable without an owner-only webview profile.".into())
}

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
fn run_child(profile_dir: PathBuf) -> Result<Reply, String> {
    use std::io::{BufRead, Read};
    use std::time::Instant;
    use tao::event::{Event, WindowEvent};
    use tao::event_loop::{ControlFlow, EventLoopBuilder};
    use tao::platform::run_return::EventLoopExtRunReturn;
    use tao::window::WindowBuilder;
    use wry::{NewWindowResponse, WebContext, WebViewBuilder};

    const SPOTIFY_WEB: &str = "https://open.spotify.com/";
    let profile = match profile_path(&profile_dir) {
        Ok(profile) => profile,
        #[cfg(windows)]
        Err(error) => {
            return Ok(Reply::ProfileFailed(
                windows_profile::HelperFailure::Location(windows_profile::Detail::from_io(&error)),
            ));
        }
        #[cfg(not(windows))]
        Err(_) => return Err(PROFILE_ERROR.into()),
    };
    #[cfg(windows)]
    if let Err(error) = windows_profile::verify(&profile) {
        return Ok(Reply::ProfileFailed(
            windows_profile::HelperFailure::Verify(windows_profile::Detail::from_io(&error)),
        ));
    }
    let profile_dir = profile.path.clone();
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let metadata = fs::symlink_metadata(&profile_dir).map_err(|_| PROFILE_ERROR)?;
        if !real_directory(&metadata)
            || metadata.uid() != unsafe { libc::geteuid() }
            || metadata.mode() & 0o077 != 0
            || fs::read_dir(&profile_dir)
                .map_err(|_| PROFILE_ERROR)?
                .next()
                .is_some()
        {
            return Err(PROFILE_ERROR.into());
        }
    }
    let mut input = Vec::new();
    io::stdin()
        .lock()
        .take(4097)
        .read_until(b'\n', &mut input)
        .map_err(|_| "Could not read sign-in configuration.")?;
    if input.len() > 4096 || input.pop() != Some(b'\n') {
        return Err("Invalid sign-in configuration.".into());
    }
    let proxy: Proxy =
        serde_json::from_slice(&input).map_err(|_| "Invalid sign-in configuration.")?;
    let proxy = match proxy {
        Proxy::Off => {
            return Err("The sign-in webview cannot reliably disable the system proxy.".into());
        }
        Proxy::System => None,
        Proxy::Http { host, port } => Some(wry::ProxyConfig::Http(wry::ProxyEndpoint {
            host,
            port: port.to_string(),
        })),
        Proxy::Socks5 { host, port } => Some(wry::ProxyConfig::Socks5(wry::ProxyEndpoint {
            host,
            port: port.to_string(),
        })),
    };
    #[cfg(target_os = "macos")]
    if proxy.is_some() {
        let version = std::process::Command::new("/usr/bin/sw_vers")
            .arg("-productVersion")
            .output()
            .ok()
            .and_then(|output| String::from_utf8(output.stdout).ok())
            .and_then(|version| version.split('.').next()?.parse::<u32>().ok());
        if version.is_none_or(|major| major < 14) {
            return Err("Manual sign-in proxies require macOS 14 or newer.".into());
        }
    }
    #[cfg(windows)]
    wry::webview_version().map_err(|_| "Could not find the sign-in webview runtime.")?;
    let mut event_loop = EventLoopBuilder::<()>::with_user_event().build();
    let monitor = || -> Result<(), String> {
        let quit = event_loop.create_proxy();
        drop(
            std::thread::Builder::new()
                .spawn(move || {
                    let _ = io::stdin().read(&mut [0]);
                    let _ = quit.send_event(());
                    std::thread::sleep(Duration::from_secs(2));
                    std::process::exit(1);
                })
                .map_err(|_| "Could not monitor the sign-in process.")?,
        );
        Ok(())
    };
    #[cfg(not(windows))]
    monitor()?;
    let window = WindowBuilder::new()
        .with_title("Sign in to Spotify")
        .build(&event_loop)
        .map_err(|_| "Could not open the sign-in window.")?;
    let mut context = WebContext::new(Some(profile_dir));
    let mut builder = WebViewBuilder::new_with_web_context(&mut context)
        .with_navigation_handler(|address| {
            url::Url::parse(&address).is_ok_and(|url| {
                url.scheme() == "https"
                    && url.port().is_none()
                    && url.username().is_empty()
                    && url.password().is_none()
                    && matches!(
                        url.host_str(),
                        Some("accounts.spotify.com" | "open.spotify.com")
                    )
            })
        })
        .with_new_window_req_handler(|_, _| NewWindowResponse::Deny)
        .with_download_started_handler(|_, _| false)
        .with_devtools(false);
    #[cfg(target_os = "macos")]
    {
        builder = builder.with_incognito(true);
    }
    #[cfg(target_os = "macos")]
    let require_proxy = proxy.is_some();
    if let Some(proxy) = proxy {
        builder = builder.with_proxy_config(proxy);
    }
    #[cfg(windows)]
    browser_gate(Reply::BrowserStarting, b'S')?;
    #[cfg(any(target_os = "macos", windows))]
    let webview = builder
        .build(&window)
        .map_err(|_| "Could not start the sign-in webview.")?;
    #[cfg(target_os = "linux")]
    let webview = {
        use tao::platform::unix::WindowExtUnix;
        use wry::WebViewBuilderExtUnix;
        let container = window
            .default_vbox()
            .ok_or("Could not open the sign-in window.")?;
        builder
            .build_gtk(container)
            .map_err(|_| "Could not start the sign-in webview.")?
    };
    #[cfg(target_os = "macos")]
    check_macos_store(&webview, require_proxy)?;
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use wry::WebViewExtWindows;

        let mut pid = 0;
        unsafe {
            webview
                .controller()
                .CoreWebView2()
                .and_then(|view| view.BrowserProcessId(&mut pid))
        }
        .map_err(|_| PROFILE_ERROR)?;
        let process = windows_profile::browser_process(pid).map_err(|_| PROFILE_ERROR)?;
        browser_gate(Reply::Browser(process.as_raw_handle() as usize), b'A')?;
        drop(process);
        monitor()?;
    }
    webview
        .load_url("https://accounts.spotify.com/login?continue=https%3A%2F%2Fopen.spotify.com%2F")
        .map_err(|_| "Could not open Spotify sign-in.")?;
    let mut result = Reply::Cancelled;
    let mut next_check = Instant::now();
    event_loop.run_return(|event, _, control_flow| {
        *control_flow = ControlFlow::WaitUntil(next_check);
        match event {
            Event::UserEvent(())
            | Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => {
                *control_flow = ControlFlow::Exit;
            }
            Event::MainEventsCleared if Instant::now() >= next_check => {
                next_check = Instant::now() + Duration::from_secs(1);
                match webview.cookies_for_url(SPOTIFY_WEB) {
                    Ok(cookies) => {
                        if let Some(cookie) = cookies.into_iter().find(|cookie| {
                            cookie.name() == "sp_dc"
                                && matches!(
                                    cookie.domain().map(|domain| domain.trim_start_matches('.')),
                                    Some("spotify.com" | "open.spotify.com")
                                )
                                && cookie.path().is_none_or(|path| path == "/")
                                && valid_cookie(cookie.value())
                        }) {
                            result = Reply::Cookie(cookie.value().to_owned());
                            *control_flow = ControlFlow::Exit;
                        }
                    }
                    Err(_) => {
                        result = Reply::Failed("Could not read the Spotify session cookie.".into());
                        *control_flow = ControlFlow::Exit;
                    }
                }
            }
            _ => {}
        }
    });
    drop(webview);
    drop(window);
    Ok(result)
}
