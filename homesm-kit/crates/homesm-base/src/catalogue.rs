//! The capability catalogue, kinds and units (`contracts/`), built into the
//! program. Shapes follow `capability.schema.json`, `kinds.schema.json` and
//! `units.schema.json` (`catalogue/shape.rs`).
//!
//! The YAML files are the source. The build reads and checks them
//! (`build.rs`, `catalogue/yaml.rs`) and builds them in as JSON, which the
//! program reads in a few milliseconds where the YAML took a second on an
//! SMHUB; the tests read the YAML files again and find the JSON equal to them.

use std::collections::HashMap;
use std::sync::OnceLock;

use serde::Serialize;

mod shape;
#[cfg(test)]
mod yaml;

pub use shape::*;

/// The catalogue's version, as announced in `hello`.
pub const VERSION: &str = "2026.11.0";

/// The catalogue as the build wrote it ([`shape::Compiled`], JSON).
const COMPILED: &str = include_str!(concat!(env!("OUT_DIR"), "/catalogue.json"));

impl ValueType {
    pub fn is_numeric(self) -> bool {
        matches!(self, ValueType::Integer | ValueType::Number)
    }
}

/// The values the catalogue marks `live`: a radar's positions, and where a
/// tracker or a car is on the map. The test of this module checks the list
/// against the catalogue's files, so that a module knows them without
/// loading the catalogue.
pub const LIVE: &[(&str, &str)] = &[
    ("target_position", "present"),
    ("target_position", "x"),
    ("target_position", "y"),
    ("target_position", "speed"),
    ("location", "latitude"),
    ("location", "longitude"),
    ("location", "accuracy"),
    ("vehicle", "latitude"),
    ("vehicle", "longitude"),
];

/// How often a device's live values go out at most, from its module to the
/// core and from the core to each screen: the latest of each, 5 times a
/// second.
pub const LIVE_EVERY_MS: u64 = 200;

/// Whether a value is live only ([`LIVE`]).
pub fn is_live(capability: &str, value: &str) -> bool {
    LIVE.iter().any(|(c, v)| *c == capability && *v == value)
}

impl CommandDef {
    /// Whether a part with these features takes the command.
    pub fn taken_with(&self, features: &[String]) -> bool {
        self.feature
            .as_ref()
            .is_none_or(|f| features.iter().any(|x| x == f))
    }
}

impl Capability {
    /// The feature `command` needs that a part with these features lacks:
    /// the reason the part cannot take it (1002), or none when it can.
    pub fn lacks_feature<'a>(&'a self, command: &str, features: &[String]) -> Option<&'a str> {
        self.command(command)
            .filter(|c| !c.taken_with(features))
            .and_then(|c| c.feature.as_deref())
    }

    pub fn value(&self, id: &str) -> Option<&ValueDef> {
        self.values.iter().find(|v| v.id == id)
    }
    pub fn command(&self, id: &str) -> Option<&CommandDef> {
        self.commands.iter().find(|c| c.id == id)
    }
    pub fn event(&self, id: &str) -> Option<&EventDef> {
        self.events.iter().find(|e| e.id == id)
    }
}

impl Units {
    pub fn unit(&self, id: &str) -> Option<&Unit> {
        self.units.iter().find(|u| u.id == id)
    }
    /// The unit values of this unit's quantity are stored in.
    pub fn stored_unit(&self, id: &str) -> Option<&str> {
        let q = &self.unit(id)?.quantity;
        self.quantities
            .iter()
            .find(|x| &x.id == q)
            .map(|x| x.stored.as_str())
    }
    /// A number in `unit` converted to the stored unit of its quantity.
    pub fn to_stored(&self, value: f64, unit: &str) -> Option<f64> {
        let u = self.unit(unit)?;
        Some(value * u.factor + u.offset)
    }
    /// Whether two units measure the same quantity.
    pub fn same_quantity(&self, a: &str, b: &str) -> bool {
        match (self.unit(a), self.unit(b)) {
            (Some(x), Some(y)) => x.quantity == y.quantity,
            _ => a == b,
        }
    }
}

/// The whole catalogue, as `/catalogue` serves it.
#[derive(Debug, Clone, Serialize)]
pub struct Catalogue {
    pub version: String,
    pub capabilities: Vec<Capability>,
    pub kinds: Vec<Kind>,
    pub units: Units,
    #[serde(skip)]
    by_id: HashMap<String, usize>,
}

impl Catalogue {
    /// The catalogue built into the program. It is checked by the tests of
    /// this crate, so loading it cannot fail at run time; if it ever did,
    /// the catalogue is empty and every check refuses.
    pub fn get() -> &'static Catalogue {
        static CAT: OnceLock<Catalogue> = OnceLock::new();
        CAT.get_or_init(|| {
            Catalogue::load().unwrap_or_else(|_| Catalogue {
                version: VERSION.into(),
                capabilities: Vec::new(),
                kinds: Vec::new(),
                units: Units {
                    format: 1,
                    quantities: Vec::new(),
                    units: Vec::new(),
                },
                by_id: HashMap::new(),
            })
        })
    }

    /// The catalogue built into the program.
    pub fn load() -> Result<Catalogue, String> {
        serde_json::from_str(COMPILED)
            .map(Catalogue::of)
            .map_err(|e| format!("the catalogue built in: {e}"))
    }

    fn of(c: shape::Compiled) -> Catalogue {
        let by_id = c
            .capabilities
            .iter()
            .enumerate()
            .map(|(i, c)| (c.id.clone(), i))
            .collect();
        Catalogue {
            version: VERSION.into(),
            capabilities: c.capabilities,
            kinds: c.kinds,
            units: c.units,
            by_id,
        }
    }

    pub fn capability(&self, id: &str) -> Option<&Capability> {
        self.by_id.get(id).map(|i| &self.capabilities[*i])
    }

    pub fn kind(&self, id: &str) -> Option<&Kind> {
        self.kinds.iter().find(|k| k.id == id)
    }

    pub fn is_protected_kind(&self, id: &str) -> bool {
        self.kind(id).is_some_and(|k| k.protected)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The YAML files read again, as the build read them.
    fn from_yaml() -> Catalogue {
        let contracts = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../contracts");
        Catalogue::of(yaml::compile(&yaml::read(&contracts).unwrap()).unwrap())
    }

    #[test]
    fn what_the_program_reads_is_what_the_yaml_files_say() {
        let built = Catalogue::load().unwrap();
        assert_eq!(
            serde_json::to_value(&built).unwrap(),
            serde_json::to_value(from_yaml()).unwrap(),
            "the catalogue built in is the YAML files', every field"
        );
        // One capability for each file of contracts/capabilities, named as
        // its file, in the order of the names.
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../contracts/capabilities");
        let mut on_disk: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter_map(|e| e.file_name().to_str()?.strip_suffix(".yaml").map(str::to_owned))
            .collect();
        on_disk.sort();
        let ids: Vec<&str> = built.capabilities.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(on_disk, ids);
        assert!(ids.len() > 100 && built.kinds.len() > 50, "{}", ids.len());
        assert!(built.capability("onoff").is_some() && built.kind("light").is_some());
    }

    #[test]
    fn a_file_that_breaks_a_rule_is_refused() {
        let contracts = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../contracts");
        let (files, kinds, units) = yaml::read(&contracts).unwrap();
        let onoff = files.iter().find(|(n, _)| n == "onoff").unwrap().1.clone();
        // A file named for another capability than it holds.
        let renamed = vec![("switch".to_owned(), onoff.clone())];
        let e = yaml::compile(&(renamed, kinds.clone(), units.clone()))
            .err()
            .unwrap();
        assert!(e.contains("holds capability onoff"), "{e}");
        // A command that needs a feature its capability lacks.
        let level = files.iter().find(|(n, _)| n == "level").unwrap().1.clone();
        let with_feature = "  - id: set_level\n    feature: nothing\n"; // text-spaces: meant
        let needs = level.replacen("  - id: set_level\n", with_feature, 1);
        assert_ne!(needs, level, "the level file's set_level command");
        let e = yaml::compile(&(vec![("level".to_owned(), needs)], kinds.clone(), units.clone()))
            .err()
            .unwrap();
        assert!(e.contains("needs the feature nothing"), "{e}");
        // A field no schema has.
        let unknown = format!("{onoff}\nlooks: round\n");
        assert!(yaml::compile(&(vec![("onoff".to_owned(), unknown)], kinds, units)).is_err());
    }

    #[test]
    fn every_file_is_listed_and_loads() {
        let cat = from_yaml();
        assert!(cat.capability("onoff").unwrap().command("turn_on").is_some());
        assert_eq!(
            cat.capability("level")
                .unwrap()
                .value("level")
                .unwrap()
                .unit
                .as_deref(),
            Some("percent")
        );
        assert!(cat.kind("light").is_some());
        // A topic's message reaches rules as the event's text.
        let topic = cat.capability("message_topic").unwrap();
        let data: Vec<&str> = topic
            .event("received")
            .unwrap()
            .data
            .iter()
            .map(|d| d.id.as_str())
            .collect();
        assert_eq!(data, ["text", "topic"]);
        assert_eq!(
            topic.command("publish").unwrap().args[0].max,
            Some(ArgMax::Number(1000.0))
        );
        assert!(cat.kind("message_topic").is_some());
        assert_eq!(cat.units.stored_unit("kilowatt_hour"), Some("watt_hour"));
        assert_eq!(cat.units.to_stored(2.0, "kilowatt"), Some(2000.0));
        assert!((cat.units.to_stored(212.0, "fahrenheit").unwrap() - 100.0).abs() < 1e-9);
        // Energy each way, gas, water and heat, with the fixed conversions of
        // their units: 3.6 MJ are 1 kWh, 1 GJ 1,000 MJ, 1 m³ 1,000 L.
        let meter = cat.capability("energy_meter").unwrap();
        assert!(meter.value("exported").unwrap().optional);
        assert_eq!(
            meter.value("exported").unwrap().statistics.as_deref(),
            Some("total")
        );
        // A net register beside them: signed, optional, a statistics kind of
        // its own; `imported` stays one every energy meter has.
        let net = meter.value("net").unwrap();
        assert!(net.optional && net.min.is_none());
        assert_eq!(net.statistics.as_deref(), Some("net"));
        assert!(!meter.value("imported").unwrap().optional);
        for (cap, total) in [
            ("gas_meter", "volume"),
            ("water_meter", "volume"),
            ("heat_meter", "energy"),
        ] {
            let def = cat.capability(cap).unwrap().value(total).unwrap();
            assert_eq!(def.statistics.as_deref(), Some("total"), "{cap}");
            assert!(cat.kind(cap).is_some(), "{cap}");
        }
        assert!((cat.units.to_stored(3.6, "megajoule").unwrap() - 1000.0).abs() < 1e-9);
        assert!(
            (cat.units.to_stored(1.0, "gigajoule").unwrap()
                - 1000.0 * cat.units.to_stored(1.0, "megajoule").unwrap())
            .abs()
                < 1e-6
        );
        assert_eq!(cat.units.to_stored(2.0, "cubic_metre"), Some(2000.0));
        assert!((cat.units.to_stored(36.0, "megajoule_per_cubic_metre").unwrap() - 10.0).abs() < 1e-9);
        assert!(!cat.units.same_quantity("cubic_metre", "kilowatt_hour"));
        // The grid's shares: each optional, so that a source gives what it
        // has, and summarised as what the grid did.
        let mix = cat.capability("grid_mix").unwrap();
        for share in ["fossil_free", "renewable"] {
            let def = mix.value(share).unwrap();
            assert!(def.optional, "{share}");
            assert_eq!(def.unit.as_deref(), Some("percent"), "{share}");
            assert_eq!(def.statistics.as_deref(), Some("measurement"), "{share}");
        }
        assert!(
            cat.kind("power_grid")
                .unwrap()
                .typical
                .iter()
                .any(|c| c == "grid_mix")
        );
        // The surplus manager's values: the main part's surplus, signed (below
        // zero while the home draws), and its loads on; each load part's
        // reason. Each optional, as each part has only its own.
        let surplus = cat.capability("surplus").unwrap();
        for v in ["power", "active", "reason"] {
            assert!(surplus.value(v).unwrap().optional, "{v}");
        }
        assert!(surplus.value("power").unwrap().min.is_some_and(|m| m < 0.0));
        assert_eq!(
            surplus.value("reason").unwrap().options,
            ["surplus", "daily", "off", "held", "stale"]
        );
    }

    #[test]
    fn the_homes_energy_is_in_money_beside_its_currency() {
        // The Energy device's costs are an amount of money, stored as it
        // is, the currency a value of its own beside them, as a price's is.
        let cat = from_yaml();
        let cap = cat.capability("home_energy").unwrap();
        for v in ["cost_today", "cost_month"] {
            assert_eq!(cap.value(v).unwrap().unit.as_deref(), Some("money"), "{v}");
        }
        assert_eq!(cat.units.stored_unit("money"), Some("money"));
        assert!(!cat.units.same_quantity("money", "money_per_kilowatt_hour"));
        assert_eq!(cap.value("currency").unwrap().kind, ValueType::Text);
        // Today's and the month's energy, always on and the price now in
        // their quantities' stored units; above usual may be below zero.
        for (v, unit) in [
            ("energy_today", "watt_hour"),
            ("energy_month", "watt_hour"),
            ("always_on", "watt"),
            ("price_now", "money_per_kilowatt_hour"),
            ("above_usual", "percent"),
        ] {
            assert_eq!(cap.value(v).unwrap().unit.as_deref(), Some(unit), "{v}");
        }
        assert!(cap.value("above_usual").unwrap().min.is_some_and(|m| m < 0.0));
        // The Energy device reports every value, but those that are absent
        // where the home has no such thing (the capacity fee's in kW): they
        // are optional.
        let optional: Vec<&str> = cap
            .values
            .iter()
            .filter(|v| v.optional)
            .map(|v| v.id.as_str())
            .collect();
        assert_eq!(
            optional,
            [
                "capacity_peak",
                "capacity_projected",
                "capacity_threshold",
                "phase_load",
                "solar_vs_forecast",
                "budget_left",
                "budget_projected"
            ]
        );
        for v in ["capacity_peak", "capacity_projected", "capacity_threshold"] {
            assert_eq!(cap.value(v).unwrap().unit.as_deref(), Some("kilowatt"), "{v}");
        }
        assert!(
            cat.kind("home_energy")
                .unwrap()
                .typical
                .iter()
                .any(|c| c == "home_energy")
        );
    }

    #[test]
    fn the_grid_meter_and_the_home_use_meter_are_kinds() {
        // The meter at the home's connection to the grid and the meter of
        // everything the home uses (an inverter's load meter) are kinds of
        // their own, from which the core asks for the role grid or takes the
        // role home (api.md, "Roles and the device tree"); both count power
        // and energy, and neither is a Matter device type.
        let cat = from_yaml();
        for id in ["grid_meter", "home_meter"] {
            let kind = cat.kind(id).unwrap();
            assert_eq!(kind.typical, ["power_measurement", "energy_meter"], "{id}");
            assert!(kind.matter_device_types.is_empty() && !kind.protected, "{id}");
        }
    }

    #[test]
    fn power_says_which_way_is_positive() {
        // Power is positive into a part and below zero out of it (a solar
        // inverter producing, a home battery discharging): the capability
        // whose value it is says so, as energy_meter does of its directions.
        let cat = from_yaml();
        let power = cat.capability("power_measurement").unwrap();
        assert!(power.value("power").unwrap().min.is_some_and(|m| m < 0.0));
        for cap in [power, cat.capability("energy_meter").unwrap()] {
            for words in ["positive into", "out of it"] {
                assert!(cap.description.contains(words), "{}: {}", cap.id, cap.description);
            }
        }
    }

    #[test]
    fn a_meters_flow_reads_back_as_the_meter_told_it() {
        // Meters tell a flow in L/h or in m³/h, to a tenth of a litre an hour
        // at the finest. Stored in L/min to the value's decimals, which a
        // module rounds to before it sends, every such flow reads back in L/h
        // as the meter told it.
        let cat = from_yaml();
        let one_l_h = cat.units.to_stored(1.0, "litre_per_hour").unwrap();
        for cap in ["gas_meter", "water_meter", "heat_meter"] {
            let def = cat.capability(cap).unwrap().value("flow").unwrap();
            let unit = def.unit.as_deref().unwrap();
            assert_eq!(cat.units.stored_unit("litre_per_hour"), Some(unit), "{cap}");
            let scale = 10f64.powi(def.decimals.unwrap() as i32);
            for tenths in 0..=20_000 {
                let told = f64::from(tenths) / 10.0;
                for (n, from) in [(told, "litre_per_hour"), (told / 1000.0, "cubic_metre_per_hour")] {
                    let sent = (cat.units.to_stored(n, from).unwrap() * scale).round() / scale;
                    let read = (sent / one_l_h * 10.0).round() / 10.0;
                    assert_eq!(read, told, "{cap}: {n} {from} is sent as {sent} {unit}");
                }
            }
        }
    }

    #[test]
    fn only_a_forecasts_states_are_periodic() {
        // A change of a state a device reports (a home battery at fault or
        // empty, a UPS on its battery, a charger faulted) is something that
        // happened, listed in the activity log. Only a forecast's weather and
        // the rain radar's rain are reported at intervals, kept as readings.
        let cat = from_yaml();
        let forecasts = [
            ("weather", "condition"),
            ("weather", "daylight"),
            ("rain_radar", "rain"),
        ];
        for cap in &cat.capabilities {
            for v in &cap.values {
                if matches!(v.kind, ValueType::Enum | ValueType::Boolean) {
                    let forecast = forecasts.contains(&(cap.id.as_str(), v.id.as_str()));
                    assert_eq!(v.changes == "periodic", forecast, "{}.{}", cap.id, v.id);
                }
            }
        }
    }

    #[test]
    fn the_live_values_are_those_the_catalogue_marks() {
        let cat = from_yaml();
        let mut marked: Vec<(String, String)> = cat
            .capabilities
            .iter()
            .flat_map(|c| {
                c.values
                    .iter()
                    .filter(|v| v.live)
                    .map(|v| (c.id.clone(), v.id.clone()))
            })
            .collect();
        marked.sort();
        let mut listed: Vec<(String, String)> = LIVE
            .iter()
            .map(|(c, v)| ((*c).to_owned(), (*v).to_owned()))
            .collect();
        listed.sort();
        assert_eq!(marked, listed, "LIVE lists every value marked live");
        assert!(is_live("target_position", "x"));
        assert!(!is_live("target_position", "field"));
        assert!(!is_live("onoff", "on"));
    }

    #[test]
    fn catalogue_serialises_for_the_api() {
        let json = serde_json::to_value(Catalogue::get()).unwrap();
        assert_eq!(json["version"], VERSION);
        assert!(json["capabilities"].as_array().unwrap().len() >= 18);
        assert!(json["units"]["units"].is_array());
    }
}
