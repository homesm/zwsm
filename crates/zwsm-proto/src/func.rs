//! Serial API function IDs (Z-Wave Host API).

pub const GET_INIT_DATA: u8 = 0x02;
pub const SET_APPLICATION_NODE_INFORMATION: u8 = 0x03;
pub const APPLICATION_COMMAND_HANDLER: u8 = 0x04;
pub const GET_CONTROLLER_CAPABILITIES: u8 = 0x05;
pub const SET_TIMEOUTS: u8 = 0x06;
pub const GET_CAPABILITIES: u8 = 0x07;
pub const SOFT_RESET: u8 = 0x08;
pub const GET_PROTOCOL_VERSION: u8 = 0x09;
pub const SERIAL_API_STARTED: u8 = 0x0A;
pub const SERIAL_API_SETUP: u8 = 0x0B;
pub const SET_RF_RECEIVE_MODE: u8 = 0x10;
pub const SEND_NODE_INFORMATION: u8 = 0x12;
pub const SEND_DATA: u8 = 0x13;
pub const SEND_DATA_MULTICAST: u8 = 0x14;
pub const GET_VERSION: u8 = 0x15;
pub const SEND_DATA_ABORT: u8 = 0x16;
pub const RF_POWER_LEVEL_SET: u8 = 0x17;
pub const GET_RANDOM: u8 = 0x1C;
pub const MEMORY_GET_ID: u8 = 0x20;
pub const MEMORY_GET_BYTE: u8 = 0x21;
pub const ENTER_BOOTLOADER: u8 = 0x27;
pub const NVM_GET_ID: u8 = 0x29;
pub const NVM_EXT_READ_LONG_BUFFER: u8 = 0x2A;
pub const NVM_EXT_WRITE_LONG_BUFFER: u8 = 0x2B;
pub const NVM_BACKUP_RESTORE: u8 = 0x2E;
pub const CLEAR_NETWORK_STATS: u8 = 0x39;
pub const GET_NETWORK_STATS: u8 = 0x3A;
pub const GET_BACKGROUND_RSSI: u8 = 0x3B;
pub const SET_LBT_THRESHOLD: u8 = 0x3C;
pub const NVM_BACKUP_RESTORE_EXT: u8 = 0x3D;
pub const REMOVE_NODE_ID_FROM_NETWORK: u8 = 0x3F;
pub const GET_NODE_PROTOCOL_INFO: u8 = 0x41;
pub const SET_DEFAULT: u8 = 0x42;
pub const ASSIGN_RETURN_ROUTE: u8 = 0x46;
pub const DELETE_RETURN_ROUTE: u8 = 0x47;
pub const REQUEST_NODE_NEIGHBOR_UPDATE: u8 = 0x48;
pub const APPLICATION_UPDATE: u8 = 0x49;
pub const ADD_NODE_TO_NETWORK: u8 = 0x4A;
pub const REMOVE_NODE_FROM_NETWORK: u8 = 0x4B;
pub const CONTROLLER_CHANGE: u8 = 0x4D;
pub const ASSIGN_PRIORITY_RETURN_ROUTE: u8 = 0x4F;
pub const SET_LEARN_MODE: u8 = 0x50;
pub const ASSIGN_SUC_RETURN_ROUTE: u8 = 0x51;
pub const REQUEST_NETWORK_UPDATE: u8 = 0x53;
pub const SET_SUC_NODE_ID: u8 = 0x54;
pub const DELETE_SUC_RETURN_ROUTE: u8 = 0x55;
pub const GET_SUC_NODE_ID: u8 = 0x56;
pub const SEND_SUC_ID: u8 = 0x57;
pub const ASSIGN_PRIORITY_SUC_RETURN_ROUTE: u8 = 0x58;
pub const EXPLORE_REQUEST_INCLUSION: u8 = 0x5E;
pub const EXPLORE_REQUEST_EXCLUSION: u8 = 0x5F;
pub const REQUEST_NODE_INFO: u8 = 0x60;
pub const REMOVE_FAILED_NODE: u8 = 0x61;
pub const IS_FAILED_NODE: u8 = 0x62;
pub const REPLACE_FAILED_NODE: u8 = 0x63;
pub const REQUEST_PROTOCOL_CC_ENCRYPTION: u8 = 0x68;
pub const FIRMWARE_UPDATE_NVM: u8 = 0x78;
pub const GET_ROUTING_INFO: u8 = 0x80;
pub const LOCK_ROUTE: u8 = 0x90;
pub const GET_PRIORITY_ROUTE: u8 = 0x92;
pub const SET_PRIORITY_ROUTE: u8 = 0x93;
pub const VIRTUAL_NODE_SET_NODE_INFO: u8 = 0xA0;
pub const GET_VIRTUAL_NODES: u8 = 0xA5;
pub const BRIDGE_APPLICATION_COMMAND_HANDLER: u8 = 0xA8;
pub const SEND_DATA_BRIDGE: u8 = 0xA9;
pub const SEND_DATA_MULTICAST_BRIDGE: u8 = 0xAB;
pub const GET_LIBRARY: u8 = 0xBD;
pub const SEND_TEST_FRAME: u8 = 0xBE;
pub const GET_PROTOCOL_STATUS: u8 = 0xBF;
pub const START_WATCHDOG: u8 = 0xD2;
pub const STOP_WATCHDOG: u8 = 0xD3;
pub const SET_MAX_ROUTING_ATTEMPTS: u8 = 0xD4;
pub const SET_MAX_SMART_START_INTERVAL: u8 = 0xD6;
pub const SHUTDOWN: u8 = 0xD9;
pub const GET_LR_NODES: u8 = 0xDA;
pub const GET_LR_CHANNEL: u8 = 0xDB;
pub const SET_LR_CHANNEL: u8 = 0xDC;
pub const SET_LR_SHADOW_NODE_IDS: u8 = 0xDD;

/// Functions the controller sends unsolicited (requests from the controller).
pub fn is_unsolicited(function: u8) -> bool {
    matches!(
        function,
        APPLICATION_COMMAND_HANDLER
            | BRIDGE_APPLICATION_COMMAND_HANDLER
            | APPLICATION_UPDATE
            | SERIAL_API_STARTED
    )
}

/// A short name for logs.
pub fn name(function: u8) -> &'static str {
    match function {
        GET_INIT_DATA => "GetSerialApiInitData",
        SET_APPLICATION_NODE_INFORMATION => "SetApplicationNodeInformation",
        APPLICATION_COMMAND_HANDLER => "ApplicationCommand",
        GET_CONTROLLER_CAPABILITIES => "GetControllerCapabilities",
        SET_TIMEOUTS => "SetSerialApiTimeouts",
        GET_CAPABILITIES => "GetSerialApiCapabilities",
        SOFT_RESET => "SoftReset",
        GET_PROTOCOL_VERSION => "GetProtocolVersion",
        SERIAL_API_STARTED => "SerialApiStarted",
        SERIAL_API_SETUP => "SerialApiSetup",
        SEND_NODE_INFORMATION => "SendNodeInformation",
        SEND_DATA => "SendData",
        SEND_DATA_MULTICAST => "SendDataMulticast",
        GET_VERSION => "GetControllerVersion",
        SEND_DATA_ABORT => "SendDataAbort",
        GET_RANDOM => "GetRandom",
        MEMORY_GET_ID => "GetControllerId",
        ENTER_BOOTLOADER => "EnterBootloader",
        NVM_GET_ID => "GetNVMId",
        NVM_BACKUP_RESTORE => "NVMBackupRestore",
        NVM_BACKUP_RESTORE_EXT => "NVMBackupRestoreExt",
        GET_NETWORK_STATS => "GetNetworkStats",
        CLEAR_NETWORK_STATS => "ClearNetworkStats",
        GET_BACKGROUND_RSSI => "GetBackgroundRSSI",
        GET_NODE_PROTOCOL_INFO => "GetNodeProtocolInfo",
        SET_DEFAULT => "HardReset",
        ASSIGN_RETURN_ROUTE => "AssignReturnRoute",
        DELETE_RETURN_ROUTE => "DeleteReturnRoute",
        REQUEST_NODE_NEIGHBOR_UPDATE => "RequestNodeNeighborUpdate",
        APPLICATION_UPDATE => "ApplicationUpdate",
        ADD_NODE_TO_NETWORK => "AddNodeToNetwork",
        REMOVE_NODE_FROM_NETWORK => "RemoveNodeFromNetwork",
        ASSIGN_PRIORITY_RETURN_ROUTE => "AssignPriorityReturnRoute",
        SET_LEARN_MODE => "SetLearnMode",
        ASSIGN_SUC_RETURN_ROUTE => "AssignSUCReturnRoute",
        REQUEST_NETWORK_UPDATE => "RequestNetworkUpdate",
        SET_SUC_NODE_ID => "SetSUCNodeId",
        DELETE_SUC_RETURN_ROUTE => "DeleteSUCReturnRoute",
        GET_SUC_NODE_ID => "GetSUCNodeId",
        ASSIGN_PRIORITY_SUC_RETURN_ROUTE => "AssignPrioritySUCReturnRoute",
        REQUEST_NODE_INFO => "RequestNodeInfo",
        REMOVE_FAILED_NODE => "RemoveFailedNode",
        IS_FAILED_NODE => "IsFailedNode",
        REPLACE_FAILED_NODE => "ReplaceFailedNode",
        REQUEST_PROTOCOL_CC_ENCRYPTION => "RequestProtocolCCEncryption",
        GET_ROUTING_INFO => "GetRoutingInfo",
        GET_PRIORITY_ROUTE => "GetPriorityRoute",
        SET_PRIORITY_ROUTE => "SetPriorityRoute",
        BRIDGE_APPLICATION_COMMAND_HANDLER => "BridgeApplicationCommand",
        SEND_DATA_BRIDGE => "SendDataBridge",
        SEND_DATA_MULTICAST_BRIDGE => "SendDataMulticastBridge",
        GET_LIBRARY => "GetLibrary",
        SEND_TEST_FRAME => "SendTestFrame",
        GET_PROTOCOL_STATUS => "GetProtocolStatus",
        START_WATCHDOG => "StartWatchdog",
        STOP_WATCHDOG => "StopWatchdog",
        SET_MAX_ROUTING_ATTEMPTS => "SetMaximumRoutingAttempts",
        SET_MAX_SMART_START_INTERVAL => "SetMaxSmartStartInclusionRequestInterval",
        SHUTDOWN => "Shutdown",
        GET_LR_NODES => "GetLongRangeNodes",
        GET_LR_CHANNEL => "GetLongRangeChannel",
        SET_LR_CHANNEL => "SetLongRangeChannel",
        SET_LR_SHADOW_NODE_IDS => "SetLongRangeShadowNodeIDs",
        _ => "Unknown",
    }
}

/// Serial API Setup (0x0B) sub-commands.
pub mod setup {
    pub const GET_SUPPORTED_COMMANDS: u8 = 0x01;
    pub const SET_TX_STATUS_REPORT: u8 = 0x02;
    pub const SET_LR_MAX_TX_POWER: u8 = 0x03;
    pub const SET_POWERLEVEL: u8 = 0x04;
    pub const GET_LR_MAX_TX_POWER: u8 = 0x05;
    pub const GET_POWERLEVEL: u8 = 0x08;
    pub const GET_MAX_PAYLOAD_SIZE: u8 = 0x10;
    pub const GET_LR_MAX_PAYLOAD_SIZE: u8 = 0x11;
    pub const SET_POWERLEVEL_16BIT: u8 = 0x12;
    pub const GET_POWERLEVEL_16BIT: u8 = 0x13;
    pub const GET_SUPPORTED_REGIONS: u8 = 0x15;
    pub const GET_REGION_INFO: u8 = 0x16;
    pub const GET_RF_REGION: u8 = 0x20;
    pub const SET_RF_REGION: u8 = 0x40;
    pub const SET_NODE_ID_TYPE: u8 = 0x80;
}
