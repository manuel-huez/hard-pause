//! Literal IP address blocks in the Windows Filtering Platform. A persistent provider and
//! sublayer with fixed keys own one block filter per address at the outbound connect
//! layers. Only filters of this provider are ever removed. Filters persist while the
//! service is stopped and across restarts.

use std::collections::BTreeSet;
use std::net::IpAddr;

use hard_pause_engine::{AddressRules, Error, Id, ProtectionIssue};
use windows::core::{GUID, PWSTR};
use windows::Win32::Foundation::HANDLE;
use windows::Win32::Foundation::{
    FWP_E_ALREADY_EXISTS, FWP_E_FILTER_NOT_FOUND, FWP_E_PROVIDER_NOT_FOUND,
    FWP_E_SUBLAYER_NOT_FOUND,
};
use windows::Win32::NetworkManagement::IpHelper::{
    GetTcpTable, SetTcpEntry, MIB_TCPROW_LH, MIB_TCPTABLE, MIB_TCP_STATE_DELETE_TCB,
};
use windows::Win32::NetworkManagement::WindowsFilteringPlatform::{
    FwpmEngineClose0, FwpmEngineOpen0, FwpmFilterAdd0, FwpmFilterCreateEnumHandle0,
    FwpmFilterDeleteById0, FwpmFilterDestroyEnumHandle0, FwpmFilterEnum0, FwpmFreeMemory0,
    FwpmProviderAdd0, FwpmProviderDeleteByKey0, FwpmSubLayerAdd0, FwpmSubLayerDeleteByKey0,
    FwpmTransactionAbort0, FwpmTransactionBegin0, FwpmTransactionCommit0, FWPM_ACTION0,
    FWPM_CONDITION_IP_REMOTE_ADDRESS, FWPM_DISPLAY_DATA0, FWPM_FILTER0, FWPM_FILTER_CONDITION0,
    FWPM_FILTER_ENUM_TEMPLATE0, FWPM_FILTER_FLAG_CLEAR_ACTION_RIGHT, FWPM_FILTER_FLAG_PERSISTENT,
    FWPM_LAYER_ALE_AUTH_CONNECT_V4, FWPM_LAYER_ALE_AUTH_CONNECT_V6, FWPM_PROVIDER0,
    FWPM_PROVIDER_FLAG_PERSISTENT, FWPM_SUBLAYER0, FWPM_SUBLAYER_FLAG_PERSISTENT, FWP_ACTION_BLOCK,
    FWP_BYTE_ARRAY16, FWP_BYTE_ARRAY16_TYPE, FWP_CONDITION_VALUE0, FWP_CONDITION_VALUE0_0,
    FWP_EMPTY, FWP_FILTER_ENUM_FULLY_CONTAINED, FWP_MATCH_EQUAL, FWP_UINT32, FWP_VALUE0,
};
use windows::Win32::System::Rpc::RPC_C_AUTHN_WINNT;

pub const PROVIDER_KEY: GUID = GUID::from_u128(0x3f6c_2b1e_8a54_4c1d_9e27_5b0d_1a6f_4c01);
pub const SUBLAYER_KEY: GUID = GUID::from_u128(0x3f6c_2b1e_8a54_4c1d_9e27_5b0d_1a6f_4c02);
const LAYERS: [GUID; 2] = [
    FWPM_LAYER_ALE_AUTH_CONNECT_V4,
    FWPM_LAYER_ALE_AUTH_CONNECT_V6,
];

#[derive(Default)]
pub struct WfpRules {
    /// Addresses applied by this process, to drop connections only to new ones.
    applied: BTreeSet<IpAddr>,
}

impl WfpRules {
    pub fn new(_data_dir: &std::path::Path) -> Self {
        Self::default()
    }
}

impl AddressRules for WfpRules {
    fn apply(
        &mut self,
        addresses: &[String],
        _block_ids: &[Id],
    ) -> Result<Vec<ProtectionIssue>, Error> {
        let addresses: BTreeSet<IpAddr> = addresses
            .iter()
            .map(|address| {
                address.parse().map_err(|_| {
                    Error::EnforcementFailed("the IP rules contain an invalid address".to_owned())
                })
            })
            .collect::<Result<_, _>>()?;
        let engine = WfpEngine::open()?;
        engine.transaction(|engine| {
            engine.ensure_provider()?;
            engine.delete_owned_filters()?;
            addresses
                .iter()
                .try_for_each(|address| engine.add_block(*address))
        })?;
        for address in addresses.difference(&self.applied) {
            if let IpAddr::V4(address) = address {
                drop_tcp_connections(u32::from_ne_bytes(address.octets()));
            }
        }
        self.applied = addresses;
        Ok(Vec::new())
    }
}

/// Removes every owned filter, the sublayer and the provider. Used by uninstall.
pub fn remove_provider() -> Result<(), Error> {
    let engine = WfpEngine::open()?;
    engine.transaction(|engine| {
        engine.delete_owned_filters()?;
        // SAFETY: valid engine handle and key.
        let status = unsafe { FwpmSubLayerDeleteByKey0(engine.0, &SUBLAYER_KEY) };
        allow(status, &[FWP_E_SUBLAYER_NOT_FOUND.0 as u32])?;
        // SAFETY: valid engine handle and key.
        let status = unsafe { FwpmProviderDeleteByKey0(engine.0, &PROVIDER_KEY) };
        allow(status, &[FWP_E_PROVIDER_NOT_FOUND.0 as u32])
    })
}

struct WfpEngine(HANDLE);

impl Drop for WfpEngine {
    fn drop(&mut self) {
        // SAFETY: the handle was opened by FwpmEngineOpen0 and is closed once.
        unsafe {
            FwpmEngineClose0(self.0);
        }
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

fn check(status: u32) -> Result<(), Error> {
    allow(status, &[])
}

fn allow(status: u32, accepted: &[u32]) -> Result<(), Error> {
    if status == 0 || accepted.contains(&status) {
        Ok(())
    } else {
        Err(Error::EnforcementFailed(format!(
            "the IP filter failed with code 0x{status:08X}"
        )))
    }
}

impl WfpEngine {
    fn open() -> Result<Self, Error> {
        let mut handle = HANDLE::default();
        // SAFETY: valid out pointer; the handle is closed by Drop.
        let status = unsafe {
            FwpmEngineOpen0(
                windows::core::PCWSTR::null(),
                RPC_C_AUTHN_WINNT,
                None,
                None,
                &mut handle,
            )
        };
        check(status)?;
        Ok(Self(handle))
    }

    fn transaction(&self, work: impl FnOnce(&Self) -> Result<(), Error>) -> Result<(), Error> {
        // SAFETY: valid engine handle.
        check(unsafe { FwpmTransactionBegin0(self.0, 0) })?;
        match work(self) {
            // SAFETY: valid engine handle with an open transaction.
            Ok(()) => check(unsafe { FwpmTransactionCommit0(self.0) }),
            Err(error) => {
                // SAFETY: valid engine handle with an open transaction.
                unsafe { FwpmTransactionAbort0(self.0) };
                Err(error)
            }
        }
    }

    fn ensure_provider(&self) -> Result<(), Error> {
        let mut name = wide("Hard Pause");
        let mut description = wide("Blocks addresses of active Hard Pause blocks.");
        let display = FWPM_DISPLAY_DATA0 {
            name: PWSTR(name.as_mut_ptr()),
            description: PWSTR(description.as_mut_ptr()),
        };
        let provider = FWPM_PROVIDER0 {
            providerKey: PROVIDER_KEY,
            displayData: display,
            flags: FWPM_PROVIDER_FLAG_PERSISTENT,
            ..Default::default()
        };
        // SAFETY: the structures and their strings outlive the calls.
        let status = unsafe { FwpmProviderAdd0(self.0, &provider, None) };
        allow(status, &[FWP_E_ALREADY_EXISTS.0 as u32])?;
        let mut provider_key = PROVIDER_KEY;
        let sublayer = FWPM_SUBLAYER0 {
            subLayerKey: SUBLAYER_KEY,
            displayData: display,
            flags: FWPM_SUBLAYER_FLAG_PERSISTENT,
            providerKey: &mut provider_key,
            weight: u16::MAX,
            ..Default::default()
        };
        // SAFETY: as above.
        let status = unsafe { FwpmSubLayerAdd0(self.0, &sublayer, None) };
        allow(status, &[FWP_E_ALREADY_EXISTS.0 as u32])
    }

    fn delete_owned_filters(&self) -> Result<(), Error> {
        for layer in LAYERS {
            for id in self.owned_filters(layer)? {
                // SAFETY: valid engine handle and filter ID.
                let status = unsafe { FwpmFilterDeleteById0(self.0, id) };
                allow(status, &[FWP_E_FILTER_NOT_FOUND.0 as u32])?;
            }
        }
        Ok(())
    }

    fn owned_filters(&self, layer: GUID) -> Result<Vec<u64>, Error> {
        let mut provider_key = PROVIDER_KEY;
        let template = FWPM_FILTER_ENUM_TEMPLATE0 {
            providerKey: &mut provider_key,
            layerKey: layer,
            enumType: FWP_FILTER_ENUM_FULLY_CONTAINED,
            actionMask: u32::MAX,
            ..Default::default()
        };
        let mut handle = HANDLE::default();
        // SAFETY: the template outlives the call; the handle is destroyed below.
        check(unsafe { FwpmFilterCreateEnumHandle0(self.0, Some(&template), &mut handle) })?;
        let mut ids = Vec::new();
        let result = loop {
            let mut entries: *mut *mut FWPM_FILTER0 = std::ptr::null_mut();
            let mut count = 0u32;
            // SAFETY: valid handles and out pointers; the entries are freed below.
            let status = unsafe { FwpmFilterEnum0(self.0, handle, 256, &mut entries, &mut count) };
            if let Err(error) = check(status) {
                break Err(error);
            }
            for index in 0..count as usize {
                // SAFETY: the engine returned `count` valid filter pointers.
                let filter = unsafe { &**entries.add(index) };
                // SAFETY: a non-null provider key points to a GUID in the same allocation.
                let ours =
                    !filter.providerKey.is_null() && unsafe { *filter.providerKey } == PROVIDER_KEY;
                if ours {
                    ids.push(filter.filterId);
                }
            }
            if !entries.is_null() {
                // SAFETY: the array was allocated by FwpmFilterEnum0.
                unsafe { FwpmFreeMemory0(&mut entries as *mut _ as *mut *mut core::ffi::c_void) };
            }
            if count < 256 {
                break Ok(ids);
            }
        };
        // SAFETY: the enumeration handle was created above.
        unsafe { FwpmFilterDestroyEnumHandle0(self.0, handle) };
        result
    }

    fn add_block(&self, address: IpAddr) -> Result<(), Error> {
        let mut name = wide("Hard Pause address block");
        let mut provider_key = PROVIDER_KEY;
        let mut bytes = FWP_BYTE_ARRAY16::default();
        let (layer, value) = match address {
            IpAddr::V4(address) => (
                FWPM_LAYER_ALE_AUTH_CONNECT_V4,
                FWP_CONDITION_VALUE0 {
                    r#type: FWP_UINT32,
                    Anonymous: FWP_CONDITION_VALUE0_0 {
                        uint32: u32::from(address),
                    },
                },
            ),
            IpAddr::V6(address) => {
                bytes.byteArray16 = address.octets();
                (
                    FWPM_LAYER_ALE_AUTH_CONNECT_V6,
                    FWP_CONDITION_VALUE0 {
                        r#type: FWP_BYTE_ARRAY16_TYPE,
                        Anonymous: FWP_CONDITION_VALUE0_0 {
                            byteArray16: &mut bytes,
                        },
                    },
                )
            }
        };
        let mut condition = FWPM_FILTER_CONDITION0 {
            fieldKey: FWPM_CONDITION_IP_REMOTE_ADDRESS,
            matchType: FWP_MATCH_EQUAL,
            conditionValue: value,
        };
        let filter = FWPM_FILTER0 {
            displayData: FWPM_DISPLAY_DATA0 {
                name: PWSTR(name.as_mut_ptr()),
                description: PWSTR::null(),
            },
            flags: FWPM_FILTER_FLAG_PERSISTENT | FWPM_FILTER_FLAG_CLEAR_ACTION_RIGHT,
            providerKey: &mut provider_key,
            layerKey: layer,
            subLayerKey: SUBLAYER_KEY,
            weight: FWP_VALUE0 {
                r#type: FWP_EMPTY,
                ..Default::default()
            },
            numFilterConditions: 1,
            filterCondition: &mut condition,
            action: FWPM_ACTION0 {
                r#type: FWP_ACTION_BLOCK,
                ..Default::default()
            },
            ..Default::default()
        };
        // SAFETY: every pointer in `filter` refers to a local that outlives the call.
        check(unsafe { FwpmFilterAdd0(self.0, &filter, None, None) })
    }
}

/// Ends existing IPv4 TCP connections to `remote` (network byte order). There is no
/// equivalent for IPv6; those connections end on their own.
fn drop_tcp_connections(remote: u32) {
    const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
    let mut size = 0u32;
    // SAFETY: size query.
    unsafe { GetTcpTable(None, &mut size, false) };
    let mut buffer = Vec::new();
    // The table can grow between the size query and the read; then `size` is the new size.
    let mut status = ERROR_INSUFFICIENT_BUFFER;
    for _ in 0..4 {
        if size == 0 {
            return;
        }
        buffer = vec![0u64; (size as usize).div_ceil(8)];
        // SAFETY: the buffer holds `size` bytes, aligned for the table.
        status = unsafe { GetTcpTable(Some(buffer.as_mut_ptr().cast()), &mut size, false) };
        if status != ERROR_INSUFFICIENT_BUFFER {
            break;
        }
    }
    if status != 0 {
        return;
    }
    let table = buffer.as_ptr().cast::<MIB_TCPTABLE>();
    // SAFETY: the table holds `dwNumEntries` rows in the buffer.
    let rows = unsafe {
        std::slice::from_raw_parts(
            std::ptr::addr_of!((*table).table).cast::<MIB_TCPROW_LH>(),
            (*table).dwNumEntries as usize,
        )
    };
    for row in rows.iter().filter(|row| row.dwRemoteAddr == remote) {
        let mut row = *row;
        row.Anonymous.dwState = MIB_TCP_STATE_DELETE_TCB.0 as u32;
        // SAFETY: the row is a valid copy.
        unsafe { SetTcpEntry(&row) };
    }
}
