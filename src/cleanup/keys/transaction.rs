//! Single-value registry isolation. Only the backup key may be created.
use super::*;
use windows_sys::Win32::{
    Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE},
    Storage::FileSystem::{CommitTransaction, CreateTransaction, RollbackTransaction},
};

pub(super) struct Transaction(HANDLE);
impl Drop for Transaction {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.0);
        }
    }
}

impl Transaction {
    pub(super) fn apply(f: impl FnOnce(&Self) -> io::Result<()>) -> io::Result<()> {
        let handle = unsafe { CreateTransaction(null_mut(), null_mut(), 0, 0, 0, 5000, null()) };
        if handle == INVALID_HANDLE_VALUE || handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        let tx = Self(handle);
        let result = f(&tx).and_then(|_| {
            if unsafe { CommitTransaction(tx.0) } == 0 {
                Err(io::Error::last_os_error())
            } else {
                Ok(())
            }
        });
        if result.is_err() {
            unsafe { RollbackTransaction(tx.0) };
        }
        result
    }

    pub(super) fn key(&self, path: &KeyPath, create_backup: bool) -> io::Result<Key> {
        self.open(path, KEY_QUERY_VALUE | KEY_SET_VALUE, create_backup)
    }

    pub(super) fn open(&self, path: &KeyPath, access: u32, create_backup: bool) -> io::Result<Key> {
        let mut out = null_mut();
        match Key::open(path, access) {
            Ok(checked) => {
                // Reopen the already checked, non-link handle without resolving
                // any component again through the transacted API.
                result(unsafe {
                    RegOpenKeyTransactedW(
                        checked.0,
                        wide("").as_ptr(),
                        0,
                        access | path.view,
                        &mut out,
                        self.0,
                        null(),
                    )
                })?;
            }
            Err(e) if create_backup && e.kind() == io::ErrorKind::NotFound => {
                let (parent, leaf) = path.path.rsplit_once('\\').ok_or_else(invalid)?;
                let base = Key::open(
                    &KeyPath {
                        path: parent.into(),
                        ..path.clone()
                    },
                    KEY_QUERY_VALUE | KEY_CREATE_SUB_KEY,
                )?;
                let mut disposition = 0;
                result(unsafe {
                    RegCreateKeyTransactedW(
                        base.0,
                        wide(leaf).as_ptr(),
                        0,
                        null(),
                        REG_OPTION_NON_VOLATILE,
                        access | path.view,
                        null(),
                        &mut out,
                        &mut disposition,
                        self.0,
                        null(),
                    )
                })?;
                let key = Key(out);
                if disposition != REG_CREATED_NEW_KEY {
                    return Err(invalid());
                }
                return Ok(key);
            }
            Err(e) => return Err(e),
        }
        Ok(Key(out))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Change {
    Isolate,
    Restore,
    Purge,
}
