//! Puts files into the trash / recycle bin, and only there: if that is not possible
//! the file stays where it is and the caller is told. Deleting for good is a
//! separate thing (`crate::ops`), never done instead of this.

use std::path::Path;

#[derive(Debug, PartialEq, Clone, Copy)]
pub enum Bin {
    Yes,
    /// This place has none (a network drive, a disk on a router, a USB stick on Windows).
    No,
    /// Known only by trying.
    Maybe,
}

#[derive(Debug, PartialEq)]
pub enum Refused {
    /// There is no trash for this file here. It was not touched.
    NoBin,
    Failed(String),
}

#[cfg(target_os = "macos")]
mod imp {
    use super::*;
    use objc2_foundation::{NSError, NSFileManager, NSSearchPathDirectory, NSSearchPathDomainMask, NSString, NSURL};

    /// NSFeatureUnsupportedError: what macOS answers where there is no trash.
    const UNSUPPORTED: isize = 3328;

    fn url(p: &Path) -> objc2::rc::Retained<NSURL> {
        NSURL::fileURLWithPath(&NSString::from_str(&p.to_string_lossy()))
    }

    /// Asks only; creates nothing.
    pub fn bin_for(p: &Path) -> Bin {
        objc2::rc::autoreleasepool(|_| {
            let found = NSFileManager::defaultManager().URLForDirectory_inDomain_appropriateForURL_create_error(
                NSSearchPathDirectory::TrashDirectory,
                NSSearchPathDomainMask::UserDomainMask,
                Some(&url(p)),
                false,
            );
            match found {
                Ok(_) => Bin::Yes,
                Err(_) if crate::listing::is_network_path(p) => Bin::No,
                Err(_) => Bin::Maybe,
            }
        })
    }

    pub fn put(p: &Path) -> Result<(), Refused> {
        if bin_for(p) == Bin::No {
            return Err(Refused::NoBin);
        }
        objc2::rc::autoreleasepool(|_| {
            let r: Result<(), objc2::rc::Retained<NSError>> = NSFileManager::defaultManager().trashItemAtURL_resultingItemURL_error(&url(p), None);
            r.map_err(|e| match e.code() {
                UNSUPPORTED => Refused::NoBin,
                _ => Refused::Failed(e.localizedDescription().to_string()),
            })
        })
    }
}

#[cfg(windows)]
mod imp {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use windows::core::{implement, Ref, Result as WResult, HRESULT, PCWSTR};
    use windows::Win32::Foundation::E_ABORT;
    use windows::Win32::Storage::FileSystem::{GetDriveTypeW, GetVolumePathNameW};
    use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_ALL, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE};
    use windows::Win32::UI::Shell::{
        FileOperation, IFileOperation, IFileOperationProgressSink, IFileOperationProgressSink_Impl, IShellItem, SHCreateItemFromParsingName,
        FOFX_EARLYFAILURE, FOFX_RECYCLEONDELETE, FOF_ALLOWUNDO, FOF_NO_UI, TSF_DELETE_RECYCLE_IF_POSSIBLE,
    };

    /// Only fixed disks have a recycle bin; elsewhere Windows deletes for good.
    pub fn bin_for(p: &Path) -> Bin {
        const DRIVE_FIXED: u32 = 3;
        let w = super::wide(p);
        let mut root = [0u16; 1024];
        if unsafe { GetVolumePathNameW(PCWSTR(w.as_ptr()), &mut root) }.is_err() {
            return Bin::No;
        }
        if unsafe { GetDriveTypeW(PCWSTR(root.as_ptr())) } == DRIVE_FIXED {
            Bin::Maybe // (it can be switched off, or the file too big for it)
        } else {
            Bin::No
        }
    }

    /// Windows turns "recycle" into "delete for good" by itself where it cannot
    /// recycle. It says so just before: stopped there.
    #[implement(IFileOperationProgressSink)]
    struct OnlyRecycle {
        stopped: Arc<AtomicBool>,
        done: Arc<AtomicBool>,
    }
    impl IFileOperationProgressSink_Impl for OnlyRecycle_Impl {
        fn PreDeleteItem(&self, flags: u32, _: Ref<'_, IShellItem>) -> WResult<()> {
            if flags & TSF_DELETE_RECYCLE_IF_POSSIBLE.0 as u32 == 0 {
                self.stopped.store(true, Ordering::SeqCst);
                return Err(E_ABORT.into());
            }
            Ok(())
        }
        fn PostDeleteItem(&self, _: u32, _: Ref<'_, IShellItem>, hr: HRESULT, _: Ref<'_, IShellItem>) -> WResult<()> {
            if hr.is_ok() {
                self.done.store(true, Ordering::SeqCst);
            }
            Ok(())
        }
        fn StartOperations(&self) -> WResult<()> {
            Ok(())
        }
        fn FinishOperations(&self, _: HRESULT) -> WResult<()> {
            Ok(())
        }
        fn PreRenameItem(&self, _: u32, _: Ref<'_, IShellItem>, _: &PCWSTR) -> WResult<()> {
            Err(E_ABORT.into())
        }
        fn PostRenameItem(&self, _: u32, _: Ref<'_, IShellItem>, _: &PCWSTR, _: HRESULT, _: Ref<'_, IShellItem>) -> WResult<()> {
            Ok(())
        }
        fn PreMoveItem(&self, _: u32, _: Ref<'_, IShellItem>, _: Ref<'_, IShellItem>, _: &PCWSTR) -> WResult<()> {
            Err(E_ABORT.into())
        }
        fn PostMoveItem(&self, _: u32, _: Ref<'_, IShellItem>, _: Ref<'_, IShellItem>, _: &PCWSTR, _: HRESULT, _: Ref<'_, IShellItem>) -> WResult<()> {
            Ok(())
        }
        fn PreCopyItem(&self, _: u32, _: Ref<'_, IShellItem>, _: Ref<'_, IShellItem>, _: &PCWSTR) -> WResult<()> {
            Err(E_ABORT.into())
        }
        fn PostCopyItem(&self, _: u32, _: Ref<'_, IShellItem>, _: Ref<'_, IShellItem>, _: &PCWSTR, _: HRESULT, _: Ref<'_, IShellItem>) -> WResult<()> {
            Ok(())
        }
        fn PreNewItem(&self, _: u32, _: Ref<'_, IShellItem>, _: &PCWSTR) -> WResult<()> {
            Ok(())
        }
        fn PostNewItem(&self, _: u32, _: Ref<'_, IShellItem>, _: &PCWSTR, _: &PCWSTR, _: u32, _: HRESULT, _: Ref<'_, IShellItem>) -> WResult<()> {
            Ok(())
        }
        fn UpdateProgress(&self, _: u32, _: u32) -> WResult<()> {
            Ok(())
        }
        fn ResetTimer(&self) -> WResult<()> {
            Ok(())
        }
        fn PauseTimer(&self) -> WResult<()> {
            Ok(())
        }
        fn ResumeTimer(&self) -> WResult<()> {
            Ok(())
        }
    }

    pub fn put(p: &Path) -> Result<(), Refused> {
        if bin_for(p) == Bin::No {
            return Err(Refused::NoBin);
        }
        let p = p.to_path_buf();
        // The shell wants a thread of its own kind.
        std::thread::spawn(move || unsafe {
            let hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
            let r = recycle(&p);
            if hr.is_ok() {
                CoUninitialize();
            }
            r
        })
        .join()
        .unwrap_or_else(|_| Err(Refused::Failed("crashed".into())))
    }

    unsafe fn recycle(p: &Path) -> Result<(), Refused> {
        let stopped = Arc::new(AtomicBool::new(false));
        let done = Arc::new(AtomicBool::new(false));
        let w = super::wide_plain(p);
        let run = || -> WResult<bool> {
            let op: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_ALL)?;
            op.SetOperationFlags(FOF_NO_UI | FOF_ALLOWUNDO | FOFX_RECYCLEONDELETE | FOFX_EARLYFAILURE)?;
            let item: IShellItem = SHCreateItemFromParsingName(PCWSTR(w.as_ptr()), None)?;
            let sink: IFileOperationProgressSink = OnlyRecycle { stopped: stopped.clone(), done: done.clone() }.into();
            op.DeleteItem(&item, &sink)?;
            op.PerformOperations()?;
            Ok(op.GetAnyOperationsAborted()?.as_bool())
        };
        let r = run();
        if stopped.load(Ordering::SeqCst) {
            return Err(Refused::NoBin);
        }
        match r {
            Ok(false) if done.load(Ordering::SeqCst) => Ok(()),
            Ok(_) => Err(Refused::Failed("aborted".into())),
            Err(e) => Err(Refused::Failed(e.message())),
        }
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
mod imp {
    use super::*;
    pub fn bin_for(_: &Path) -> Bin {
        Bin::No
    }
    pub fn put(_: &Path) -> Result<(), Refused> {
        Err(Refused::NoBin)
    }
}

pub use imp::{bin_for, put};

/// For Windows calls, long paths included (which need the `\\?\` form).
#[cfg(windows)]
pub fn wide(p: &Path) -> Vec<u16> {
    let s = p.to_string_lossy();
    let s = if s.len() < 240 || s.starts_with(r"\\?\") {
        s.into_owned()
    } else if let Some(unc) = s.strip_prefix(r"\\") {
        format!(r"\\?\UNC\{unc}")
    } else {
        format!(r"\\?\{s}")
    };
    s.replace('/', "\\").encode_utf16().chain(Some(0)).collect()
}
/// For the shell, which does not know the `\\?\` form.
#[cfg(windows)]
fn wide_plain(p: &Path) -> Vec<u16> {
    let s = p.to_string_lossy();
    let s = match s.strip_prefix(r"\\?\UNC\") {
        Some(r) => format!(r"\\{r}"),
        None => s.strip_prefix(r"\\?\").unwrap_or(&s).to_string(),
    };
    s.replace('/', "\\").encode_utf16().chain(Some(0)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A file made here goes to the real trash (and nothing else does).
    #[cfg(any(target_os = "macos", windows))]
    #[test]
    fn a_sample_goes_to_the_trash() {
        let d = std::env::temp_dir().join(format!("ppt-trash-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let p = d.join(format!("ponponthumbs-test-sample-{}.jpg", std::process::id()));
        std::fs::write(&p, b"sample").unwrap();
        std::fs::write(d.join("other.jpg"), b"stays").unwrap();
        assert_ne!(bin_for(&p), Bin::No);
        put(&p).unwrap();
        assert!(!p.exists());
        assert!(d.join("other.jpg").exists());
        // It is really there, not deleted (looked up by its own name, then removed).
        #[cfg(target_os = "macos")]
        {
            let t = std::path::PathBuf::from(std::env::var("HOME").unwrap()).join(".Trash").join(p.file_name().unwrap());
            // (reading the trash folder may not be allowed: then removing it is not either)
            if let Ok(b) = std::fs::read(&t) {
                assert_eq!(b, b"sample");
                std::fs::remove_file(&t).ok();
            }
        }
        assert!(matches!(put(&p), Err(Refused::Failed(_))), "gone");
        std::fs::remove_dir_all(&d).ok();
    }

    /// Where there is no trash the file is not touched. Folders to try it in (disk
    /// images, network paths) come from PPT_NO_TRASH, separated by `;`.
    #[test]
    fn without_a_trash_nothing_happens() {
        let Ok(list) = std::env::var("PPT_NO_TRASH") else { return };
        for d in list.split(';').filter(|s| !s.is_empty()) {
            let p = Path::new(d).join(format!("ponponthumbs-test-sample-{}.jpg", std::process::id()));
            std::fs::write(&p, b"sample").unwrap();
            eprintln!("{d}: {:?}", bin_for(&p));
            assert_ne!(bin_for(&p), Bin::Yes);
            assert_eq!(put(&p), Err(Refused::NoBin), "{d}");
            assert_eq!(std::fs::read(&p).unwrap(), b"sample");
            std::fs::remove_file(&p).unwrap();
        }
    }
}
