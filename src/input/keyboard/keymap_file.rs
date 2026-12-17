use std::ffi::CString;
use std::os::unix::io::{AsFd, BorrowedFd};

use siphasher::sip128::SipHasher;
use tracing::error;
use xkbcommon::xkb::{self, KEYMAP_FORMAT_TEXT_V1, Keymap};

use crate::utils::SealedFile;

/// Unique ID for a keymap
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct KeymapFileId([u8; 16]);

impl KeymapFileId {
    fn for_keymap(keymap: &str) -> Self {
        // Use a hash, so `keymap` events aren't sent when keymap hasn't changed, particularly
        // with `virtual-keyboard-unstable-v1`.
        Self(SipHasher::new().hash(keymap.as_bytes()).as_bytes())
    }
}

/// Wraps an XKB keymap into a sealed file or stores as just a string for sending to WlKeyboard over an fd
#[derive(Debug)]
pub struct KeymapFile {
    sealed: Option<SealedFile>,
    keymap: String,
    id: KeymapFileId,
}

impl KeymapFile {
    /// Turn the keymap into a string using KEYMAP_FORMAT_TEXT_V1, create a sealed file for it, and store the string
    pub fn new(keymap: &Keymap) -> Self {
        let name = c"smithay-keymap";
        let keymap = keymap.get_as_string(KEYMAP_FORMAT_TEXT_V1);
        let sealed = SealedFile::with_content(name, &CString::new(keymap.as_str()).unwrap());

        if let Err(err) = sealed.as_ref() {
            error!("Error when creating sealed keymap file: {}", err);
        }

        Self {
            id: KeymapFileId::for_keymap(&keymap),
            sealed: sealed.ok(),
            keymap,
        }
    }

    #[cfg(feature = "wayland_frontend")]
    pub(crate) fn change_keymap(&mut self, keymap: &Keymap) {
        let keymap = keymap.get_as_string(xkb::KEYMAP_FORMAT_TEXT_V1);

        let name = c"smithay-keymap-file";
        let sealed = SealedFile::with_content(name, &CString::new(keymap.clone()).unwrap());

        if let Err(err) = sealed.as_ref() {
            error!("Error when creating sealed keymap file: {}", err);
        }

        self.id = KeymapFileId::for_keymap(&keymap);
        self.sealed = sealed.ok();
        self.keymap = keymap;
    }

    #[cfg(feature = "wayland_frontend")]
    /// Run a closure with the file descriptor to ensure safety
    pub fn with_fd<F>(&self, supports_sealed: bool, cb: F) -> Result<(), std::io::Error>
    where
        F: FnOnce(BorrowedFd<'_>, usize),
    {
        use std::io::Write;

        if let Some(file) = supports_sealed.then_some(self.sealed.as_ref()).flatten() {
            cb(file.as_fd(), file.size());
        } else {
            let mut file = writable_file()?;
            file.write_all(self.keymap.as_bytes())?;
            file.flush()?;

            cb(file.as_fd(), self.keymap.len());
        }
        Ok(())
    }

    /// Send the keymap contained within to a WlKeyboard
    pub fn send(
        &self,
        keyboard: &wayland_server::protocol::wl_keyboard::WlKeyboard,
    ) -> Result<(), std::io::Error> {
        use wayland_server::{Resource, protocol::wl_keyboard::KeymapFormat};

        self.with_fd(keyboard.version() >= 7, |fd, size| {
            keyboard.keymap(KeymapFormat::XkbV1, fd, size as u32);
        })
    }

    /// Get this keymap's unique ID.
    pub(crate) fn id(&self) -> KeymapFileId {
        self.id
    }
}

/// A file for a client that may map the keymap `MAP_SHARED`, which Linux before 6.7 refuses on a
/// write-sealed memfd: an unsealed memfd where the kernel has one, else an unlinked file in
/// `$XDG_RUNTIME_DIR` when that is an absolute, private directory of this user, else in the
/// system's temporary directory.
#[cfg(feature = "wayland_frontend")]
fn writable_file() -> std::io::Result<std::fs::File> {
    #[cfg(any(target_os = "linux", target_os = "freebsd", target_os = "android"))]
    if let Ok(fd) = rustix::fs::memfd_create(c"smithay-keymap", rustix::fs::MemfdFlags::CLOEXEC) {
        return Ok(fd.into());
    }
    match runtime_dir() {
        Some(dir) => tempfile::tempfile_in(dir),
        None => tempfile::tempfile(),
    }
}

#[cfg(feature = "wayland_frontend")]
fn runtime_dir() -> Option<std::path::PathBuf> {
    use std::path::{Component, PathBuf};

    let dir = PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR")?);
    if !dir.is_absolute() || dir.components().any(|c| c == Component::ParentDir) {
        return None;
    }
    is_private_dir(&dir).then_some(dir)
}

#[cfg(feature = "wayland_frontend")]
fn is_private_dir(dir: &std::path::Path) -> bool {
    use std::os::unix::fs::MetadataExt;

    std::fs::metadata(dir).is_ok_and(|meta| {
        meta.is_dir() && meta.uid() == rustix::process::getuid().as_raw() && meta.mode() & 0o077 == 0
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use xkbcommon::xkb;

    #[test]
    fn test_keymap_file_id() {
        let id1 = KeymapFileId::for_keymap("keymap data 1");
        let id2 = KeymapFileId::for_keymap("keymap data 2");
        let id3 = KeymapFileId::for_keymap("keymap data 1");

        assert_ne!(id1, id2);
        assert_eq!(id1, id3);
    }

    #[test]
    fn test_keymap_file_creation() {
        let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
        let xkb_config = crate::input::keyboard::XkbConfig::default();
        let keymap = xkb_config.compile_keymap(&context).unwrap();
        let keymap_file = KeymapFile::new(&keymap);

        assert_ne!(keymap_file.id().0, [0_u8; 16]);
    }

    #[cfg(feature = "wayland_frontend")]
    #[test]
    fn test_keymap_file_maps_shared_and_private() {
        use rustix::mm::{MapFlags, ProtFlags, mmap, munmap};

        let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
        let keymap = crate::input::keyboard::XkbConfig::default()
            .compile_keymap(&context)
            .unwrap();
        let keymap_file = KeymapFile::new(&keymap);
        let expected = keymap_file.keymap.as_bytes();

        for (supports_sealed, flags) in [(false, MapFlags::SHARED), (true, MapFlags::PRIVATE)] {
            keymap_file
                .with_fd(supports_sealed, |fd, size| {
                    assert!(size >= expected.len());
                    let mapped = unsafe {
                        let ptr = mmap(std::ptr::null_mut(), size, ProtFlags::READ, flags, fd, 0).unwrap();
                        let mapped = std::slice::from_raw_parts(ptr.cast::<u8>(), size).to_vec();
                        munmap(ptr, size).unwrap();
                        mapped
                    };
                    assert_eq!(&mapped[..expected.len()], expected);
                })
                .unwrap();
        }
    }

    #[cfg(feature = "wayland_frontend")]
    #[test]
    fn test_is_private_dir() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(is_private_dir(dir.path()));
        assert!(!is_private_dir(&dir.path().join("missing")));
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(!is_private_dir(dir.path()));
    }
}
