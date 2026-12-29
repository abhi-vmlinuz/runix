//! User/group resolution for `User=` and `Group=`.
//!
//! Names are resolved with libc's `getpwnam` / `getgrnam` (single-threaded
//! daemon), numeric ids are accepted directly, and supplementary groups are
//! computed in the parent with `getgrouplist` so the child can apply them with
//! only async-signal-safe syscalls between `fork` and `exec`.
//!
//! musl caveat: `runix` is built as a static musl binary, so musl's
//! `getpwnam`/`getgrouplist` only consult local files (`/etc/passwd`,
//! `/etc/group`). glibc NSS modules such as SSSD or LDAP are not loaded. This
//! is sufficient for local accounts on Arch/Void; network-backed user lookup
//! would require an optional glibc build or reading the user database directly.

use std::ffi::CString;
use std::io;

/// Resolved credentials for a service process.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Identity {
    /// Target uid (`User=`).
    pub uid: Option<u32>,
    /// Target gid (`Group=`, or the user's primary gid when only `User=` is set).
    pub gid: Option<u32>,
    /// Supplementary groups for `User=`, including the primary group.
    pub groups: Vec<u32>,
}

#[derive(Debug)]
struct UserEntry {
    uid: u32,
    gid: Option<u32>,
    name: String,
}

fn lookup_user_entry(name: &str) -> io::Result<UserEntry> {
    if let Ok(uid) = name.parse::<u32>() {
        // SAFETY: getpwuid returns a pointer into libc's static storage;
        // it is read immediately and we are single-threaded.
        unsafe {
            let pw = libc::getpwuid(uid as libc::uid_t);
            if !pw.is_null() {
                let c_name = std::ffi::CStr::from_ptr((*pw).pw_name);
                return Ok(UserEntry {
                    uid,
                    gid: Some((*pw).pw_gid),
                    name: c_name.to_string_lossy().into_owned(),
                });
            }
        }
        return Ok(UserEntry {
            uid,
            gid: None,
            name: String::new(),
        });
    }

    let c_name = CString::new(name)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "user name contains NUL"))?;
    // SAFETY: same as above, using getpwnam.
    unsafe {
        let pw = libc::getpwnam(c_name.as_ptr());
        if pw.is_null() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("unknown user '{name}'"),
            ));
        }
        let c_name = std::ffi::CStr::from_ptr((*pw).pw_name);
        Ok(UserEntry {
            uid: (*pw).pw_uid,
            gid: Some((*pw).pw_gid),
            name: c_name.to_string_lossy().into_owned(),
        })
    }
}

fn lookup_group_id(name: &str) -> io::Result<u32> {
    if let Ok(id) = name.parse::<u32>() {
        return Ok(id);
    }
    let c_name = CString::new(name)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "group name contains NUL"))?;
    // SAFETY: getgrnam returns a pointer into libc's static storage;
    // read immediately in a single-threaded daemon.
    unsafe {
        let gr = libc::getgrnam(c_name.as_ptr());
        if gr.is_null() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("unknown group '{name}'"),
            ));
        }
        Ok((*gr).gr_gid)
    }
}

/// Compute the supplementary groups for `name` (including `primary_gid`).
fn user_groups(name: &str, primary_gid: u32) -> Vec<u32> {
    if name.is_empty() {
        return Vec::new();
    }
    let Ok(c_name) = CString::new(name) else {
        return Vec::new();
    };
    let mut ngroups: libc::c_int = 32;
    let mut buf: Vec<libc::gid_t> = vec![0; ngroups as usize];
    // SAFETY: buf is valid for ngroups entries; getgrouplist updates ngroups.
    let rc = unsafe {
        libc::getgrouplist(
            c_name.as_ptr(),
            primary_gid as libc::gid_t,
            buf.as_mut_ptr(),
            &mut ngroups,
        )
    };
    if rc < 0 {
        // Buffer was too small: ngroups now holds the required size.
        if ngroups <= 0 || ngroups as usize > 4096 {
            return vec![primary_gid];
        }
        buf.resize(ngroups as usize, 0);
        // SAFETY: buf is large enough now.
        let rc = unsafe {
            libc::getgrouplist(
                c_name.as_ptr(),
                primary_gid as libc::gid_t,
                buf.as_mut_ptr(),
                &mut ngroups,
            )
        };
        if rc < 0 {
            return vec![primary_gid];
        }
    }
    buf.truncate(ngroups.max(0) as usize);
    buf
}

/// Resolve `User=` / `Group=` into a complete identity.
pub fn resolve_identity(user: Option<&str>, group: Option<&str>) -> io::Result<Identity> {
    let mut identity = Identity {
        gid: group.map(lookup_group_id).transpose()?,
        ..Identity::default()
    };

    if let Some(user) = user {
        let entry = lookup_user_entry(user)?;
        identity.uid = Some(entry.uid);
        let gid = identity.gid.or(entry.gid).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("numeric user '{user}' has no passwd entry; specify Group="),
            )
        })?;
        identity.gid = Some(gid);
        identity.groups = user_groups(&entry.name, gid);
    }

    Ok(identity)
}

/// Compare in the parent: an unprivileged supervisor may inherit the requested
/// groups but cannot call setgroups, even to reinstall the same list.
pub fn needs_setgroups(identity: &Identity) -> io::Result<bool> {
    if identity.uid.is_none() && identity.gid.is_none() {
        return Ok(false);
    }
    // An unprivileged process cannot call setgroups, even to install the
    // groups it already has. Leave its supplementary groups untouched.
    if unsafe { libc::geteuid() } != 0 {
        return Ok(false);
    }
    let count = unsafe { libc::getgroups(0, std::ptr::null_mut()) };
    if count < 0 {
        return Err(io::Error::last_os_error());
    }
    let mut current = vec![0 as libc::gid_t; count as usize];
    if count > 0 {
        let read = unsafe { libc::getgroups(count, current.as_mut_ptr()) };
        if read < 0 {
            return Err(io::Error::last_os_error());
        }
        current.truncate(read as usize);
    }
    let current_set: std::collections::BTreeSet<u32> = current.into_iter().collect();
    let target_set: std::collections::BTreeSet<u32> = identity.groups.iter().copied().collect();
    Ok(current_set != target_set)
}

/// Apply a resolved identity in a freshly forked child.
///
/// # Safety
/// Must only be called between `fork` and `exec` in a single-threaded process.
/// Uses only async-signal-safe syscalls (`geteuid`, `getegid`, `setgroups`,
/// `setgid`, `setuid`) and no allocation.
pub unsafe fn apply_in_child(identity: &Identity, set_groups: bool) -> io::Result<()> {
    unsafe {
        let euid = libc::geteuid();
        let egid = libc::getegid();
        let changing_uid = identity.uid.is_some_and(|uid| uid != euid);
        let changing_gid = identity.gid.is_some_and(|gid| gid != egid);

        if set_groups {
            let groups = identity.groups.as_ptr().cast::<libc::gid_t>();
            if libc::setgroups(identity.groups.len(), groups) != 0 {
                return Err(io::Error::from_raw_os_error(*libc::__errno_location()));
            }
        }
        if changing_gid
            && let Some(gid) = identity.gid
            && libc::setgid(gid as libc::gid_t) != 0
        {
            return Err(io::Error::from_raw_os_error(*libc::__errno_location()));
        }
        if changing_uid
            && let Some(uid) = identity.uid
            && libc::setuid(uid as libc::uid_t) != 0
        {
            return Err(io::Error::from_raw_os_error(*libc::__errno_location()));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numeric_ids() {
        assert_eq!(lookup_user_entry("1000").unwrap().uid, 1000);
        assert_eq!(lookup_group_id("100").unwrap(), 100);
        assert_eq!(lookup_user_entry("0").unwrap().uid, 0);
        assert_eq!(lookup_group_id("0").unwrap(), 0);
    }

    #[test]
    fn unknown_names_error() {
        let err = lookup_user_entry("definitely-not-a-real-user-xyz").unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::NotFound);
        let err = lookup_group_id("definitely-not-a-real-group-xyz").unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::NotFound);
    }

    #[test]
    fn root_name_resolves_to_zero() {
        assert_eq!(lookup_user_entry("root").unwrap().uid, 0);
        assert_eq!(lookup_group_id("root").unwrap(), 0);
    }

    #[test]
    fn resolve_identity_for_root() {
        let identity = resolve_identity(Some("root"), None).unwrap();
        assert_eq!(identity.uid, Some(0));
        assert_eq!(identity.gid, Some(0));
        assert!(
            identity.groups.contains(&0),
            "groups: {:?}",
            identity.groups
        );
    }

    #[test]
    fn resolve_identity_group_only() {
        let identity = resolve_identity(None, Some("root")).unwrap();
        assert_eq!(identity.uid, None);
        assert_eq!(identity.gid, Some(0));
        assert!(identity.groups.is_empty());
    }

    #[test]
    fn numeric_user_without_passwd_entry_requires_explicit_group() {
        let err = resolve_identity(Some("4294967294"), None).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        let identity = resolve_identity(Some("4294967294"), Some("1234")).unwrap();
        assert_eq!(identity.uid, Some(4294967294));
        assert_eq!(identity.gid, Some(1234));
        assert!(identity.groups.is_empty());
    }

    #[test]
    fn resolve_identity_default_is_empty() {
        let identity = resolve_identity(None, None).unwrap();
        assert_eq!(identity, Identity::default());
    }

    #[test]
    fn explicit_numeric_group_does_not_gain_root_groups() {
        let identity = resolve_identity(None, Some("1234")).unwrap();
        assert_eq!(identity.uid, None);
        assert_eq!(identity.gid, Some(1234));
        assert!(identity.groups.is_empty());
    }

    #[test]
    fn apply_in_child_noop_for_current_identity() {
        // Applying no changes must succeed in a forked child.
        let identity = Identity {
            uid: Some(unsafe { libc::geteuid() }),
            gid: Some(unsafe { libc::getegid() }),
            groups: vec![],
        };
        let pid = unsafe { libc::fork() };
        assert!(pid >= 0, "fork failed");
        if pid == 0 {
            let rc = unsafe { apply_in_child(&identity, false) };
            let code = if rc.is_ok() { 0 } else { 1 };
            unsafe { libc::_exit(code) };
        }
        let mut status: libc::c_int = 0;
        let res = unsafe { libc::waitpid(pid, &mut status, 0) };
        assert_eq!(res, pid);
        assert_eq!(
            runix_core::ChildExit::from_wait_status(status),
            Some(runix_core::ChildExit::Exited(0))
        );
    }
}
