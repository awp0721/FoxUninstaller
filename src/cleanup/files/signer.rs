//! Additional evidence for already registered local executables. A valid
//! signature alone says nothing about which product owns a registry entry.
use super::{fixed, identity, product::open_image};
use crate::cleanup::rules::clean_text;
use std::{fs::File, os::windows::io::AsRawHandle, path::Path};
use windows_sys::Win32::{
    Foundation::{HANDLE, INVALID_HANDLE_VALUE},
    Security::{
        Cryptography::{
            CERT_NAME_ATTR_TYPE, CertGetNameStringW, szOID_COMMON_NAME, szOID_ORGANIZATION_NAME,
        },
        WinTrust::*,
    },
    Storage::FileSystem::{GetFinalPathNameByHandleW, VOLUME_NAME_DOS},
};

pub(in crate::cleanup) fn same_publisher(first: &Path, second: &Path, publisher: &str) -> bool {
    clean_text(publisher) && first != second && matches_pair(first, second, publisher).is_some()
}

pub(in crate::cleanup) fn signed_by(path: &Path, publisher: &str) -> bool {
    if !clean_text(publisher) {
        return false;
    }
    let Some(name) = local_exe(path) else {
        return false;
    };
    let Some((_pins, file, before)) = open_image(path) else {
        return false;
    };
    signature(name, &file, publisher).is_some()
        && identity(&file, false).is_ok_and(|after| after == before)
}

fn local_exe(path: &Path) -> Option<&str> {
    let name = path.to_str()?;
    crate::command::local_path(name)?;
    (path.extension()?.eq_ignore_ascii_case("exe") && fixed(path.ancestors().last()?))
        .then_some(name)
}

fn matches_pair(first: &Path, second: &Path, publisher: &str) -> Option<()> {
    let (a, b) = (local_exe(first)?, local_exe(second)?);
    // Keep both files and their ancestors pinned for the entire comparison.
    let (_dirs_a, fa, before_a) = open_image(first)?;
    let (_dirs_b, fb, before_b) = open_image(second)?;
    if before_a.identity == before_b.identity
        || signature(a, &fa, publisher)? != signature(b, &fb, publisher)?
        || identity(&fa, false).ok()? != before_a
        || identity(&fb, false).ok()? != before_b
    {
        return None;
    }
    Some(())
}

fn signature(name: &str, file: &File, publisher: &str) -> Option<Vec<u8>> {
    let handle = file.as_raw_handle();
    let mut resolved = vec![0u16; name.encode_utf16().count() + 5];
    let n = unsafe {
        GetFinalPathNameByHandleW(
            handle,
            resolved.as_mut_ptr(),
            resolved.len() as u32,
            VOLUME_NAME_DOS,
        )
    } as usize;
    let actual = String::from_utf16(resolved.get(..n)?).ok()?;
    if !actual.strip_prefix(r"\\?\")?.eq_ignore_ascii_case(name) {
        return None;
    }

    let path = crate::wide(name);
    let mut info = WINTRUST_FILE_INFO {
        cbStruct: size_of::<WINTRUST_FILE_INFO>() as u32,
        pcwszFilePath: path.as_ptr(),
        hFile: handle,
        ..Default::default()
    };
    let mut settings = WINTRUST_SIGNATURE_SETTINGS {
        cbStruct: size_of::<WINTRUST_SIGNATURE_SETTINGS>() as u32,
        dwFlags: WSS_GET_SECONDARY_SIG_COUNT,
        cSecondarySigs: u32::MAX, // Reject providers that do not report the count.
        ..Default::default()
    };
    let mut trust = WINTRUST_DATA {
        cbStruct: size_of::<WINTRUST_DATA>() as u32,
        dwUIChoice: WTD_UI_NONE,
        fdwRevocationChecks: WTD_REVOKE_WHOLECHAIN,
        dwUnionChoice: WTD_CHOICE_FILE,
        Anonymous: WINTRUST_DATA_0 { pFile: &mut info },
        dwStateAction: WTD_STATEACTION_VERIFY,
        dwProvFlags: WTD_CACHE_ONLY_URL_RETRIEVAL
            | WTD_REVOCATION_CHECK_CHAIN_EXCLUDE_ROOT
            | WTD_DISABLE_MD2_MD4,
        pSignatureSettings: &mut settings,
        ..Default::default()
    };
    let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
    // Only zero is success. Pair every VERIFY with CLOSE, even on failure.
    let verify = |action: &mut _, trust: &mut WINTRUST_DATA| unsafe {
        WinVerifyTrust(
            INVALID_HANDLE_VALUE,
            action,
            std::ptr::from_mut(trust).cast(),
        )
    };
    let status = verify(&mut action, &mut trust);
    let der = if status == 0
        && !trust.hWVTStateData.is_null()
        && settings.cSecondarySigs == 0
        && settings.dwVerifiedSigIndex == 0
    {
        // SAFETY: provider pointers are used only while the verified state is open.
        unsafe { verified_leaf(trust.hWVTStateData, publisher) }
    } else {
        None
    };
    trust.dwStateAction = WTD_STATEACTION_CLOSE;
    if verify(&mut action, &mut trust) != 0 {
        return None;
    }
    der
}

// Take the primary signer's leaf from the successful verification itself,
// never a timestamp countersigner or an arbitrary certificate in the file.
unsafe fn verified_leaf(state: HANDLE, publisher: &str) -> Option<Vec<u8>> {
    let provider = unsafe { WTHelperProvDataFromStateData(state) };
    let info = unsafe { provider.as_ref()? };
    if info.dwError != 0 || info.dwFinalError != 0 || info.csSigners != 1 {
        return None;
    }
    let signer = unsafe { WTHelperGetProvSignerFromChain(provider, 0, 0, 0) };
    let primary = unsafe { signer.as_ref()? };
    let chain = unsafe { primary.pChainContext.as_ref()? };
    if primary.dwError != 0
        || primary.csCertChain < 2
        || chain.cChain != 1
        || chain.TrustStatus.dwErrorStatus != 0
    {
        return None;
    }
    let leaf = unsafe { WTHelperGetProvCertFromChain(signer, 0).as_ref()? };
    let cert = unsafe { leaf.pCert.as_ref()? };
    if leaf.dwError != 0
        || leaf.fTestCert != 0
        || leaf.fSelfSigned != 0
        || leaf.dwRevokedReason != 0
        || cert.pbCertEncoded.is_null()
        || !(1..=65536).contains(&cert.cbCertEncoded)
    {
        return None;
    }
    let expected = crate::wide(publisher);
    for oid in [szOID_COMMON_NAME, szOID_ORGANIZATION_NAME] {
        // One spare code unit prevents a truncated longer name matching.
        let mut value = vec![0u16; expected.len() + 1];
        let n = unsafe {
            CertGetNameStringW(
                leaf.pCert,
                CERT_NAME_ATTR_TYPE,
                0,
                oid.cast(),
                value.as_mut_ptr(),
                value.len() as u32,
            )
        } as usize;
        if value.get(..n)? != expected {
            return None;
        }
    }
    // Copy out the complete DER before the provider releases its chain.
    Some(
        unsafe { std::slice::from_raw_parts(cert.pbCertEncoded, cert.cbCertEncoded as usize) }
            .to_vec(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_ambiguous_inputs_before_opening_any_file() {
        let path = Path::new(r"C:\Example\Example.exe");
        assert!(!same_publisher(path, path, "Example AB"));
        for publisher in ["", " Example AB", "Example AB ", "Example\0AB"] {
            assert!(!same_publisher(path, Path::new("other.exe"), publisher));
            assert!(!signed_by(path, publisher));
        }
        for path in [
            r"app.exe",
            r"\\server\share\app.exe",
            r"C:\a.exe:b.exe",
            r"C:\a.dll",
        ] {
            assert!(local_exe(Path::new(path)).is_none());
            assert!(!signed_by(Path::new(path), "Example AB"));
        }
    }
}
