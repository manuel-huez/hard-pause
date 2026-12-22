//! Authenticode: a valid, trusted signature on a file and the subject of its signer.
//! The subject, not the certificate thumbprint, identifies the publisher, so a renewed
//! certificate keeps working.

use std::path::Path;

use windows::core::{GUID, HSTRING, PCWSTR};
use windows::Win32::Foundation::{HWND, TRUST_E_NOSIGNATURE};
use windows::Win32::Security::Cryptography::{
    CertNameToStrW, CERT_X500_NAME_STR, X509_ASN_ENCODING,
};
use windows::Win32::Security::WinTrust::{
    WTHelperGetProvSignerFromChain, WTHelperProvDataFromStateData, WinVerifyTrust,
    WINTRUST_ACTION_GENERIC_VERIFY_V2, WINTRUST_DATA, WINTRUST_DATA_0, WINTRUST_FILE_INFO,
    WTD_CACHE_ONLY_URL_RETRIEVAL, WTD_CHOICE_FILE, WTD_REVOKE_NONE, WTD_STATEACTION_CLOSE,
    WTD_STATEACTION_VERIFY, WTD_UI_NONE,
};

/// `Ok(None)` for an unsigned file; `Err` for a signature that is invalid or does not
/// chain to a trusted root; otherwise the X.500 subject of the signing certificate.
pub fn signer_subject(path: &Path) -> Result<Option<String>, String> {
    let path = HSTRING::from(path.as_os_str());
    let mut file = WINTRUST_FILE_INFO {
        cbStruct: std::mem::size_of::<WINTRUST_FILE_INFO>() as u32,
        pcwszFilePath: PCWSTR(path.as_ptr()),
        ..Default::default()
    };
    let mut data = WINTRUST_DATA {
        cbStruct: std::mem::size_of::<WINTRUST_DATA>() as u32,
        dwUIChoice: WTD_UI_NONE,
        fdwRevocationChecks: WTD_REVOKE_NONE,
        dwUnionChoice: WTD_CHOICE_FILE,
        Anonymous: WINTRUST_DATA_0 { pFile: &mut file },
        dwStateAction: WTD_STATEACTION_VERIFY,
        dwProvFlags: WTD_CACHE_ONLY_URL_RETRIEVAL,
        ..Default::default()
    };
    let mut action: GUID = WINTRUST_ACTION_GENERIC_VERIFY_V2;
    let no_window = HWND(-1isize as *mut _);
    // SAFETY: `data` and `file` outlive both calls. The signer is read from the state of
    // the same verification, before the second call closes it.
    unsafe {
        let status = WinVerifyTrust(
            no_window,
            &mut action,
            (&mut data as *mut WINTRUST_DATA).cast(),
        );
        let result = match status {
            0 => verified_subject(&data)
                .map(Some)
                .ok_or_else(|| "the signer cannot be read".to_owned()),
            status if status == TRUST_E_NOSIGNATURE.0 => Ok(None),
            status => Err(format!("the signature is not valid (0x{status:08X})")),
        };
        data.dwStateAction = WTD_STATEACTION_CLOSE;
        WinVerifyTrust(
            no_window,
            &mut action,
            (&mut data as *mut WINTRUST_DATA).cast(),
        );
        result
    }
}

/// # Safety
/// `data` must hold the state of a successful `WTD_STATEACTION_VERIFY` call.
unsafe fn verified_subject(data: &WINTRUST_DATA) -> Option<String> {
    // SAFETY: the provider data, signer and chain belong to the open verification state.
    unsafe {
        let provider = WTHelperProvDataFromStateData(data.hWVTStateData);
        if provider.is_null() {
            return None;
        }
        let signer = WTHelperGetProvSignerFromChain(provider, 0, false, 0);
        if signer.is_null() || (*signer).csCertChain == 0 || (*signer).pasCertChain.is_null() {
            return None;
        }
        let certificate = (*(*signer).pasCertChain).pCert;
        if certificate.is_null() || (*certificate).pCertInfo.is_null() {
            return None;
        }
        let name = &(*(*certificate).pCertInfo).Subject;
        let length = CertNameToStrW(X509_ASN_ENCODING, name, CERT_X500_NAME_STR, None);
        if length <= 1 {
            return None;
        }
        let mut buffer = vec![0u16; length as usize];
        let written = CertNameToStrW(
            X509_ASN_ENCODING,
            name,
            CERT_X500_NAME_STR,
            Some(&mut buffer),
        );
        buffer.truncate((written as usize).saturating_sub(1));
        String::from_utf16(&buffer).ok()
    }
}
