//! The Windows Firewall rule that lets paired devices on the local network reach this
//! service. It is not part of enforcement; see `wfp` for that.

use hard_pause_engine::Error;
use hard_pause_windows::names::SERVICE_DISPLAY_NAME;
use windows::core::BSTR;
use windows::Win32::NetworkManagement::WindowsFirewall::{
    INetFwPolicy2, INetFwRule, NetFwPolicy2, NetFwRule, NET_FW_ACTION_ALLOW,
    NET_FW_IP_PROTOCOL_ANY, NET_FW_PROFILE2_DOMAIN, NET_FW_PROFILE2_PRIVATE, NET_FW_RULE_DIR_IN,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
};

const RULE: &str = "Hard Pause device sync";

/// Allows this service, from the local subnet, on private and domain networks.
pub fn allow_local_network() -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|error| error.to_string())?;
    with_policy(|policy| {
        // SAFETY: COM calls on this thread, which `with_policy` initialized.
        unsafe {
            let rules = policy.Rules()?;
            // A rule from an earlier install can name another folder.
            rules.Remove(&BSTR::from(RULE))?;
            let rule: INetFwRule = CoCreateInstance(&NetFwRule, None, CLSCTX_INPROC_SERVER)?;
            rule.SetName(&BSTR::from(RULE))?;
            rule.SetDescription(&BSTR::from(
                "Lets paired devices on the local network keep the same plans.",
            ))?;
            rule.SetGrouping(&BSTR::from(SERVICE_DISPLAY_NAME))?;
            // Not by service name: that matches only services with their own SID.
            rule.SetApplicationName(&BSTR::from(exe.to_string_lossy().as_ref()))?;
            rule.SetProtocol(NET_FW_IP_PROTOCOL_ANY.0)?;
            rule.SetRemoteAddresses(&BSTR::from("LocalSubnet"))?;
            rule.SetDirection(NET_FW_RULE_DIR_IN)?;
            rule.SetProfiles(NET_FW_PROFILE2_PRIVATE.0 | NET_FW_PROFILE2_DOMAIN.0)?;
            rule.SetAction(NET_FW_ACTION_ALLOW)?;
            rule.SetEnabled(true.into())?;
            rules.Add(&rule)
        }
    })
    .map_err(|error| error.to_string())
}

pub fn remove() -> Result<(), Error> {
    // SAFETY: as above. Removing a missing rule succeeds.
    with_policy(|policy| unsafe { policy.Rules()?.Remove(&BSTR::from(RULE)) })
        .map_err(|error| Error::EnforcementFailed(error.to_string()))
}

fn with_policy(
    work: impl FnOnce(&INetFwPolicy2) -> windows::core::Result<()>,
) -> windows::core::Result<()> {
    // SAFETY: a successful initialization is paired with one uninitialization, after the
    // policy object is released.
    unsafe {
        let initialized = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
        let result = CoCreateInstance(&NetFwPolicy2, None, CLSCTX_INPROC_SERVER)
            .and_then(|policy: INetFwPolicy2| work(&policy));
        if initialized {
            CoUninitialize();
        }
        result
    }
}
