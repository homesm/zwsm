//! The command classes the Z-Wave specification defines, from the Alliance's XML.

pub struct CcSpec {
    pub id: u16,
    /// The newest version the specification defines.
    pub version: u8,
    pub name: &'static str,
    pub label: &'static str,
    pub commands: &'static [CmdSpec],
}

pub struct CmdSpec {
    pub id: u8,
    pub name: &'static str,
    pub label: &'static str,
}

pub struct DeviceClassSpec {
    pub generic: u8,
    pub specific: Option<u8>,
    pub name: &'static str,
}

pub fn cc(id: u16) -> Option<&'static CcSpec> {
    let ccs = super::spec_gen::CCS;
    ccs.binary_search_by_key(&id, |c| c.id).ok().map(|i| &ccs[i])
}

/// The command class's name as people read it ("Multilevel Switch"), or its number.
pub fn cc_name(id: u16) -> String {
    match super::names::name(id) {
        Some(n) => n.to_string(),
        None => match cc(id) {
            Some(c) => c.label.trim_start_matches("Command Class ").to_string(),
            None => format!("Unknown CC 0x{id:02x}"),
        },
    }
}

pub fn command_name(cc_id: u16, cmd: u8) -> Option<&'static str> {
    cc(cc_id)?.commands.iter().find(|c| c.id == cmd).map(|c| c.label)
}

pub fn device_class_name(generic: u8, specific: Option<u8>) -> Option<&'static str> {
    super::spec_gen::DEVICE_CLASSES
        .iter()
        .find(|d| d.generic == generic && d.specific == specific)
        .map(|d| d.name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn looks_up_classes_and_commands() {
        assert_eq!(cc(0x26).map(|c| c.version), Some(4));
        assert_eq!(cc_name(0x26), "Multilevel Switch");
        assert_eq!(command_name(0x26, 0x03), Some("Switch Multilevel Report"));
        assert_eq!(device_class_name(0x07, Some(0x01)), Some("Notification Sensor"));
    }
}
