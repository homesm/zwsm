//! What a device's own words say about an energy total, for the modules
//! that map totals they did not define themselves (ESPHome's sensors, Home
//! Assistant's discovery): only energy drawn becomes an `energy_meter`'s
//! `imported`, the one value the core counts as the home's use, and a
//! device's energy is counted once (`docs/development/modules.md`, "Energy
//! totals").
//!
//! The words are matched in the id and the name of the total, lower case
//! and without accents (`é` as `e`, `ł` as `l`, `ß` as `ss`), split where
//! letters and digits end and where a lower-case letter meets an upper-case
//! one (`YieldTotal`, `energy_today`, `Energie Rücklieferung`). A part of a
//! word is found inside one word, or from the start of a word on across
//! the words after it ("fed in"), never from inside one word into the
//! next. They are the words people write in the languages these devices
//! are set up in: English, German, Dutch, French, Spanish, Italian,
//! Portuguese, Polish, the Nordic languages and Czech.
//!
//! Electricity is the default: a load not counted cannot be seen on the
//! Energy page, which is worse than one counted. A total is heat or gas only
//! in MJ or GJ, or when its words name the heat or the gas measured ("Heat
//! energy", "Wärmemenge", "Gas consumption") and none beside them makes it
//! electricity: beside heat made, a word of electricity used or of a thing
//! that uses it ("Baseboard heat energy"); beside a heat meter's heat or
//! gas, a word of electricity.
//!
//! Heat or gas goes to its own meter (`docs/development/modules.md`, "Gas,
//! water and heat"): [`names_gas`] tells a gas meter's total from a heat
//! meter's by the same lists; [`meters_named`], [`heat_power`] and [`side`]
//! read the words of a flow, a power or a temperature beside such a meter;
//! [`watt_hours`], [`litres`] and [`litres_a_minute`] read their units.

use std::collections::BTreeSet;

/// What an energy total counts, by its words.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Counts {
    /// Energy drawn: nothing says otherwise.
    Drawn,
    /// Heat or gas (a heat meter's, a gas meter's energy, a heat pump's
    /// heat): not electricity, never added to it.
    HeatOrGas,
    /// Energy returned to the grid, produced, exported, fed in, injected or
    /// sold, the yield of solar panels, or what a vehicle's battery gives
    /// the home: not the home's use.
    Returned,
    /// Energy into or out of a battery (its charge, its discharge): moved
    /// within the home, not its use.
    Stored,
    /// A count of an hour, a day, a week, a month or a year, which starts
    /// again at its end: not a meter.
    Period,
}

/// Parts of words that say energy went out or was made, by language:
/// English, German, Dutch, French, Spanish and Portuguese, Italian, Polish
/// and the Nordic languages, Czech.
const RETURNED: &[&[&str]] = &[
    &[
        "export",
        "feed",
        "fedin",
        "inject",
        "togrid",
        "intogrid",
        "intothegrid",
        "produc",
        "yield",
        "photovolt",
    ],
    &[
        "einspeis",
        "ruckspeis",
        "rueckspeis",
        "rucklief",
        "ruecklief",
        "lieferung",
        "abgabe",
        "uberschuss",
        "ueberschuss",
        "erzeug",
        "ertrag",
        "verkauf",
    ],
    &["terug", "opgewek", "opwek", "opbrengst"],
    &["produit", "surplus", "revente", "genere"],
    &[
        "inyect", "injet", "vertid", "excedent", "devuelt", "devolvid", "produz", "generad", "generaci",
        "gerada", "gerado", "geraca",
    ],
    &["immess", "immiss", "cedut", "esport", "prodott", "fotovolt"],
    &[
        "eksport", "oddan", "oddawan", "sprzedan", "wyslan", "produk", "produs", "generow", "tilnet",
        "tillnat", "tuott", "vienti", "myyty", "syotet", "verkkoon",
    ],
    &["vyrob", "pretok", "dodavk"],
];

/// Words that hold a part of [`RETURNED`] and say nothing of the kind,
/// names of what draws energy: a panel's feeder, a fridge or cooling
/// ("Refrigerador", "Refrigeração", "Cámara refrigerada", which hold
/// "gerado", "geração" and "gerada"), a media player ("Reproductor"), an
/// awning ("Zonnescherm"), a sunbed ("Zonnebank", "Solarium"), a converter
/// ("Convertidor", which holds "vertid"), a maker of ice or steam
/// ("Výrobník ledu"), a heat or steam generator ("Wärmeerzeuger",
/// "Dampferzeuger") and a factory's hall ("Produktionshalle"); and a store
/// of electricity, a home battery ("Solarspeicher", [`STORES`]).
const NOT_RETURNED: &[&str] = &[
    "solarspeicher",
    "feeder",
    "refriger",
    "reproduc",
    "zonnescherm",
    "zonnebank",
    "solarium",
    "convertid",
    "vyrobnik",
    "warmeerzeug",
    "waermeerzeug",
    "dampferzeug",
    "produktionshall",
];

/// Parts of words that say energy went out, came back or was made (a
/// return, a generator, the sun's), as [`RETURNED`], but in the names of
/// things that draw too: unless the name says it draws ([`DRAWS`]).
const RETURNED_UNLESS_DRAWS: &[&str] = &["return", "generat", "solar", "zonne"];

/// Whole words of the kind: "reverse" (but "Reverse osmosis").
const RETURNED_WORDS_UNLESS_DRAWS: &[&str] = &["reverse"];

/// Parts of words that name a thing that draws energy, beside a word of
/// [`RETURNED_UNLESS_DRAWS`]: a pump ("Solarpumpe", "Pool solar pump"), a
/// heater ("Solar water heater", "Calentador solar"), a maker of steam
/// ("Steam generator", "Générateur de vapeur"), reverse osmosis.
const DRAWS: &[&str] = &[
    "pump",
    "pomp",
    "bomba",
    "heater",
    "calentador",
    "aquecedor",
    "riscaldat",
    "chauffe",
    "boiler",
    "steam",
    "dampf",
    "vapeur",
    "vapore",
    "stoom",
    "osmos",
];

/// Whole words that name such a thing: a fan ("Return fan").
const DRAWS_WORDS: &[&str] = &["fan", "fans", "vapor"];

/// Whole words that say it: "PV" (and "PV1"), "sold", "negative" and
/// energy "minus"; "out" and "received" as [`out_or_received`] reads them.
const RETURNED_WORDS: &[&str] = &[
    "pv", "sold", "sell", "selling", "sald", "solgt", "salg", "negative", "minus",
];

/// Phrases of heat made or given, by language: whole words one after
/// another, the last read from its start ("Heat energy", "Heat
/// production"). A heat pump's heat ("Heat pump heat energy"), or an
/// electric heater's, which the words beside them tell apart
/// ([`Medium::Made`]).
const HEAT_MADE_PHRASES: &[&[&str]] = &[
    &["heat", "energ"],
    &["heat", "output"],
    &["heat", "produc"],
    &["heat", "deliver"],
    &["thermal", "energ"],
    &["thermische", "energ"],
    &["warmte", "energ"],
    &["energie", "thermique"],
    &["energie", "calorifique"],
    &["energia", "termica"],
    &["energia", "cieplna"],
    &["tepelna", "energie"],
];

/// Phrases of heat that a heat meter counts or district heating delivers,
/// as [`HEAT_MADE_PHRASES`] ([`Medium::Metered`]).
const HEAT_METER_PHRASES: &[&[&str]] = &[
    &["heat", "quantit"],
    &["heat", "meter"],
    &["district", "heat"],
    &["quantite", "de", "chaleur"],
    &["compteur", "de", "chaleur"],
    &["chauffage", "urbain"],
    &["contador", "de", "calor"],
    &["contatore", "di", "calore"],
    &["calefaccion", "urbana"],
    &["aquecimento", "urbano"],
    &["licznik", "ciepla"],
    &["cieplo", "sieciowe"],
    &["meric", "tepla"],
    &["dalkove", "vytapeni"],
];

/// Parts of words that name heat made in one word: "Wärmeenergie",
/// "Värmeenergi", "Warmteenergie", "Lämpöenergia" ([`Medium::Made`]).
const HEAT_MADE_PARTS: &[&str] = &[
    "warmeenerg",
    "waermeenerg",
    "varmeenerg",
    "warmteenerg",
    "lampoenerg",
];

/// Parts of words that name the heat a heat meter counts or district
/// heating delivers in one word: "Wärmemenge", "Wärmezähler", "Fernwärme",
/// "Heizwärme", "värmemängd", "Fjärrvärme", "Warmtemeter",
/// "Stadsverwarming", "Kaukolämpö", "Lämpömäärä", "Ciepłomierz",
/// "Teleriscaldamento" ([`Medium::Metered`]).
const HEAT_METER_PARTS: &[&str] = &[
    "warmemeng",
    "waermemeng",
    "warmezahl",
    "waermezaehl",
    "fernwarm",
    "fernwaerm",
    "heizwarm",
    "heizwaerm",
    "varmemangd",
    "varmematar",
    "varmemaler",
    "fjarrvarm",
    "fjernvarm",
    "warmtemeter",
    "warmtehoeveel",
    "stadsverwarm",
    "kaukolampo",
    "lampomaar",
    "cieplomierz",
    "teleriscald",
];

/// Phrases of gas measured, by language, as [`HEAT_MADE_PHRASES`]: "Gas
/// energy", "Gas consumption", "Gas Verbrauch", "Natural gas",
/// "Consommation de gaz", "Consumo gas" ([`Medium::Metered`]).
const GAS_PHRASES: &[&[&str]] = &[
    &["gas", "energ"],
    &["gas", "consum"],
    &["gas", "usag"],
    &["gas", "meter"],
    &["gas", "total"],
    &["gas", "verbr"],
    &["gas", "forbr"],
    &["gas", "zahl"],
    &["gas", "zaehl"],
    &["kaasun", "kulut"],
    &["natural", "gas"],
    &["consommation", "de", "gaz"],
    &["consommation", "gaz"],
    &["compteur", "de", "gaz"],
    &["compteur", "gaz"],
    &["gaz", "naturel"],
    &["consumo", "gas"],
    &["consumo", "de", "gas"],
    &["contatore", "gas"],
    &["contador", "de", "gas"],
    &["gas", "natural"],
    &["zuzycie", "gazu"],
    &["licznik", "gazu"],
    &["gaz", "ziemny"],
    &["spotreba", "plynu"],
    &["zemni", "plyn"],
];

/// Parts of words that name gas measured in one word: "Gasverbrauch",
/// "Gaszähler", "Erdgas", "Gasverbruik", "Gasförbrukning", "Maakaasu"
/// ([`Medium::Metered`]).
const GAS_PARTS: &[&str] = &[
    "gasverbr",
    "gaszahl",
    "gaszaehl",
    "gasmeter",
    "gasmaler",
    "gasmatar",
    "gasforbr",
    "gasenerg",
    "erdgas",
    "aardgas",
    "naturgas",
    "maakaasu",
    "kaasunkulut",
    "kaasumittar",
    "plynomer",
];

/// The units of a total that is heat or gas whatever its words: MJ and GJ,
/// in which no electricity is counted.
const HEAT_OR_GAS_UNITS: &[&str] = &["mj", "gj"];

/// What the words of a medium name, which tells which words beside them
/// make the total electricity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Medium {
    /// Heat made or given, which electricity may have made: a word beside
    /// it of electricity, of electricity used ([`USED_WORDS`],
    /// [`USED_STARTS`]) or of a thing that heats or burns
    /// ([`APPLIANCE_WORDS`], [`APPLIANCE_STARTS`], [`APPLIANCE_PARTS`])
    /// makes it the electricity that thing used ("Baseboard heat energy",
    /// "Heat Energy Consumption").
    Made,
    /// The heat a heat meter counts, district heating's, or gas: what is
    /// used of it is heat or gas used ("Gas meter consumption", "Fernwärme
    /// Verbrauch"), whatever it went to ("Gasverbrauch Therme", "Wärmemenge
    /// Fußbodenheizung"). Only a word of electricity or of its power beside
    /// it ([`ELECTRICITY_WORDS`], [`ELECTRICITY_STARTS`]) makes it
    /// electricity.
    Metered,
}

/// Whole words of electricity's power, beside any words of a medium.
const ELECTRICITY_WORDS: &[&str] = &["moc", "teho", "effekt"];

/// The starts of words of electricity and of its power, beside any words
/// of a medium.
const ELECTRICITY_STARTS: &[&str] = &[
    "electr",
    "elec",
    "elektr",
    "elettr",
    "eletr",
    "strom",
    "stroom",
    "prad",
    "sahko",
    "power",
    "leistung",
    "puissance",
    "potenc",
    "potenz",
    "vermogen",
];

/// Whole words beside heat made that say electricity was used for it
/// (used, input).
const USED_WORDS: &[&str] = &["used", "use", "uses", "input", "inputs"];

/// The starts of words beside heat made that say electricity was used for
/// it: consumed, in the languages read.
const USED_STARTS: &[&str] = &[
    "consum",
    "consomm",
    "usag",
    "verbrauch",
    "verbruik",
    "forbru",
    "kulut",
    "zuzyc",
    "spotreb",
    "pobor",
    "pobran",
    "odber",
    "eingang",
];

/// Whole words beside heat made that name a thing that heats with
/// electricity, as [`APPLIANCE_STARTS`] does: an aux or a back-up heater, a
/// mat, a heat gun, a hob.
const APPLIANCE_WORDS: &[&str] = &[
    "aux", "back", "mat", "mats", "matte", "matten", "mata", "matta", "gun", "hob",
];

/// The starts of words beside heat made that name a thing that heats or
/// burns: a baseboard, a floor, an auxiliary, emergency or back-up heater,
/// a heat strip, a lamp, an infrared panel, an immersion heater, an
/// element, a cable, a panel, a heater, a radiator, a printer, a dryer, a
/// boiler, a furnace, a stove, an oven, a cooker, a grill, a fire, a
/// tumble dryer, a sauna, in the languages read.
const APPLIANCE_STARTS: &[&str] = &[
    "baseboard",
    "vloer",
    "golv",
    "gulv",
    "lattia",
    "podlog",
    "plancher",
    "suelo",
    "pavimento",
    "auxiliar",
    "zusatz",
    "emergenc",
    "notheiz",
    "nood",
    "backup",
    "strip",
    "lamp",
    "infrar",
    "immers",
    "heizstab",
    "tauchsied",
    "elpatron",
    "element",
    "grzalk",
    "cable",
    "kabel",
    "panel",
    "paneel",
    "panneau",
    "pannell",
    "heater",
    "radiator",
    "radiateur",
    "radiador",
    "grzejnik",
    "printer",
    "drucker",
    "imprimant",
    "impresora",
    "stampant",
    "drukark",
    "skrivar",
    "dryer",
    "drier",
    "trockn",
    "droger",
    "secador",
    "seche",
    "asciugatric",
    "suszark",
    "torktumlar",
    "boiler",
    "chaudiere",
    "caldera",
    "caldaia",
    "kessel",
    "ketel",
    "kedel",
    "kociol",
    "kotel",
    "therme",
    "furnace",
    "stove",
    "oven",
    "ofen",
    "horno",
    "forno",
    "piekarnik",
    "ugn",
    "ovn",
    "trouba",
    "herd",
    "cooker",
    "kocher",
    "cuisiniere",
    "kuchenk",
    "grill",
    "fire",
    "feuer",
    "kamin",
    "kominek",
    "chemine",
    "chimenea",
    "tumble",
    "sauna",
    "kiuas",
];

/// Parts of words, anywhere in them, beside heat made that name a floor
/// that heats: "Floor", "Underfloor", "Fußbodenheizung".
const APPLIANCE_PARTS: &[&str] = &["floor", "fussboden"];

/// Starts of words that hold one of [`APPLIANCE_STARTS`] and name no
/// appliance: the Finnish heat, "lämpö" ("Lämpöpumppu", a heat pump).
const NOT_APPLIANCE: &[&str] = &["lampo"];

/// Whether a word beside words of a medium makes the total electricity.
fn makes_electricity(x: &str, medium: Medium) -> bool {
    if ELECTRICITY_WORDS.contains(&x) || ELECTRICITY_STARTS.iter().any(|s| x.starts_with(s)) {
        return true;
    }
    medium == Medium::Made
        && (USED_WORDS.contains(&x)
            || USED_STARTS.iter().any(|s| x.starts_with(s))
            || APPLIANCE_WORDS.contains(&x)
            || APPLIANCE_PARTS.iter().any(|s| x.contains(s))
            || (APPLIANCE_STARTS.iter().any(|s| x.starts_with(s))
                && !NOT_APPLIANCE.iter().any(|s| x.starts_with(s))))
}

/// The spans of a text's words that name heat or gas measured, `(from,
/// to, medium)`: a phrase of whole words, its last word read from its
/// start, or a word that holds a part of one.
fn medium_spans(w: &[String]) -> Vec<(usize, usize, Medium)> {
    let lists = [
        (HEAT_MADE_PARTS, HEAT_MADE_PHRASES, Medium::Made),
        (HEAT_METER_PARTS, HEAT_METER_PHRASES, Medium::Metered),
        (GAS_PARTS, GAS_PHRASES, Medium::Metered),
    ];
    let mut out = Vec::new();
    for i in 0..w.len() {
        for (parts, phrases, m) in lists {
            out.extend(spans_at(w, i, parts, phrases).into_iter().map(|(a, b)| (a, b, m)));
        }
    }
    out
}

/// The spans of words from word `i` on that a list names: a word that
/// holds one of `parts`, or one of `phrases`, whole words one after
/// another, its last word read from its start.
fn spans_at(w: &[String], i: usize, parts: &[&str], phrases: &[&[&str]]) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    if parts.iter().any(|p| w[i].contains(p)) {
        out.push((i, i + 1));
    }
    for p in phrases {
        let n = p.len();
        let fits = i + n <= w.len()
            && (0..n).all(|k| {
                if k + 1 == n {
                    w[i + k].starts_with(p[k])
                } else {
                    w[i + k] == p[k]
                }
            });
        if fits {
            out.push((i, i + n));
        }
    }
    out
}

/// Whether words hold a part or a phrase of the lists ([`spans_at`]).
fn named_by(w: &[String], parts: &[&str], phrases: &[&[&str]]) -> bool {
    (0..w.len()).any(|i| !spans_at(w, i, parts, phrases).is_empty())
}

/// Whether a total is heat or gas, energy that is no electricity: in MJ
/// or GJ, whatever its words; or named by the heat or the gas measured
/// with no word beside it that makes it electricity ([`Medium`]). Heat
/// made beside a word of electricity used or of a thing that uses it
/// draws ("Baseboard heat energy", "Heat Energy Consumption"); a heat
/// meter's heat, district heating's and gas, used by whatever, are heat
/// or gas ("Heat meter consumption", "Gasverbrauch Therme"), unless a
/// word of electricity stands beside them. Electricity is the default,
/// as a load not counted is lost to the Energy page: a heat pump's energy
/// ("Heat pump energy") draws, its heat ("Heat pump heat energy") is heat,
/// and heat or gas alone ("Garage heat", "Gas boiler") draws.
fn heat_or_gas(per_text: &[Vec<String>], unit: &str) -> bool {
    if HEAT_OR_GAS_UNITS.contains(&unit.trim().to_lowercase().as_str()) {
        return true;
    }
    let mut media = Vec::new();
    let mut beside = Vec::new();
    for w in per_text {
        let spans = medium_spans(w);
        media.extend(spans.iter().map(|s| s.2));
        beside.extend(
            (0..w.len())
                .filter(|i| !spans.iter().any(|(a, b, _)| (*a..*b).contains(i)))
                .map(|i| w[i].as_str()),
        );
    }
    media
        .iter()
        .any(|m| !beside.iter().any(|x| makes_electricity(x, *m)))
}

/// Words of an outlet before "out" ("Socket out energy"): an output of a
/// relay, a plug or a strip, which draws.
const OUTLET_WORDS: &[&str] = &[
    "socket", "sockets", "outlet", "outlets", "plug", "plugs", "relay", "relays", "strip", "port", "channel",
    "ch", "switch", "usb",
];

/// Words after "received" that make it energy drawn: "received from the
/// grid", "received grid energy".
const RECEIVED_FROM: &[&str] = &[
    "from", "grid", "mains", "net", "netz", "network", "utility", "supply",
];

/// Whether a text's words say energy out by "out" or "received": "out" as
/// a word of its own that no number follows and no word of an outlet comes
/// before, its number between them or not ("Energy out", "Grid out", but
/// "Out 1 energy", "Energy Out1", "Socket out energy" and "Relay 1 out
/// energy" are a relay's or a strip's outputs); "received", a meter's word
/// for energy out ("Summation received"), unless a word of the grid or
/// "from" follows it ("received from the grid" is drawn).
fn out_or_received(w: &[String]) -> bool {
    (0..w.len()).any(|i| out_or_received_at(w, i))
}

/// Whether the word at `i` is such an "out" or "received" ([`out_or_received`]).
fn out_or_received_at(w: &[String], i: usize) -> bool {
    let next = w.get(i + 1).map(String::as_str);
    // The word before, past a number: "Relay 1 out", "Ch1 out".
    let before = match i.checked_sub(1).map(|j| w[j].as_str()) {
        Some(n) if digits(n) => i.checked_sub(2).map(|j| w[j].as_str()),
        b => b,
    };
    match w[i].as_str() {
        "out" => !next.is_some_and(digits) && !before.is_some_and(|b| OUTLET_WORDS.contains(&b)),
        "received" => !next.is_some_and(|n| RECEIVED_FROM.contains(&n)),
        _ => false,
    }
}

/// Parts of words that name a battery, anywhere in a word (Finnish: akku,
/// akun, akusto, so "Kotiakun", a home battery's; Tesla's Powerwall). A
/// van's "pakun" holds "akun", and is a vehicle's.
const BATTERY: &[&str] = &[
    "batter",
    "bateri",
    "akku",
    "akun",
    "akusto",
    "accu",
    "akumul",
    "powerwall",
];

/// Parts of words that name a store of electricity, a home battery, with
/// the German "Speicher" (a store): no other store of the word is a
/// battery, a bare "Speicher" and a store of heat or water among them
/// ("Pufferspeicher", "Schichtspeicher", "WW-Speicher").
const STORES: &[&str] = &[
    "batteriespeicher",
    "stromspeicher",
    "hausspeicher",
    "heimspeicher",
    "solarspeicher",
    "pvspeicher",
    "akkuspeicher",
];

/// Whether the words name a battery: a word of one ([`is_battery`]), a
/// store of electricity ([`is_store`]), or Huawei's LUNA with its number
/// ("LUNA2000").
fn names_battery(w: &[String]) -> bool {
    (0..w.len()).any(|i| battery_word(w, i))
}

/// Whether the word at `i` names a battery: a word of one, a store of
/// electricity, or LUNA with its number after it.
fn battery_word(w: &[String], i: usize) -> bool {
    is_battery(&w[i]) || is_store(w, i) || w[i] == "luna" && w.get(i + 1).is_some_and(|n| digits(n))
}

/// Whether a word names a battery ([`BATTERY`]).
fn is_battery(x: &str) -> bool {
    BATTERY.iter().any(|b| x.contains(b))
}

/// Parts of words that make a store of electricity in the same compound a
/// store of heat, a night storage heater ("Nachtstromspeicher",
/// "Stromspeicherheizung", "Stromspeicherofen"), no battery.
const HEAT_STORE: &[&str] = &["nacht", "heiz", "ofen", "warme", "waerme"];

/// Whether the word at `i` names a store of electricity ([`STORES`]; not in
/// a compound with a word of heat, [`HEAT_STORE`]), or is the "Speicher" of
/// "PV Speicher" and "PV-Speicher".
fn is_store(w: &[String], i: usize) -> bool {
    STORES.iter().any(|s| w[i].contains(s)) && !HEAT_STORE.iter().any(|h| w[i].contains(h))
        || w[i].starts_with("speicher") && i >= 1 && w[i - 1] == "pv"
}

/// Whether a word starts with a word of a battery, or, in Finnish, of its
/// charge or discharge or of a charger: the rest of a vehicle's compound
/// ("Autobatterie", "Bilbatteri", "Autoakku", "Autolataus").
fn battery_or_its_charge_first(x: &str) -> bool {
    BATTERY
        .iter()
        .chain(&["latau", "laturi", "purku", "purkau"])
        .any(|b| x.starts_with(b))
}

/// Parts of words that name a battery's charge or discharge, anywhere in a
/// word.
const CHARGE: &[&str] = &[
    "charg", "ladung", "laden", "geladen", "entlad", "ontlad", "oplad", "laddning", "ladning", "urladd",
    "utlad", "aflad", "carga", "descarg", "carreg", "carica", "scaric", "ladowan", "rozladow", "nabij",
    "vybij", "latau", "ladatt", "purku", "purkau", "purett",
];

/// The stems of a charge that count only at a word's start, right after a
/// prefix of charging up ([`CHARGE_UP`]) or right after a word of a battery
/// or a store inside one compound ([`CHARGE_AFTER`]): the German "Lade-"
/// ("Ladeenergie", "Aufladeenergie", "Akkuladeenergie"), the Dutch "laad-",
/// the Swedish "ladd-" ("uppladdad") and the Norwegian "lading"
/// ("opplading"), never after other letters ("Blade", "Schublade").
const CHARGE_STEMS: &[&str] = &["lade", "laad", "ladd", "lading"];

/// The prefixes of charging up that a stem of [`CHARGE_STEMS`] may follow,
/// longest first: op, opp, up, upp, auf, re.
const CHARGE_UP: &[&str] = &["opp", "upp", "auf", "op", "up", "re"];

/// The ends of the words of a battery or a store that a stem of
/// [`CHARGE_STEMS`] may follow inside one compound ("Akkuladung",
/// "Batterieladeenergie", "Hausspeicherladung").
const CHARGE_AFTER: &[&str] = &[
    "batterie", "batterij", "battery", "batteri", "akku", "accu", "akkus", "accus",
];

/// Whether a word names a charge or a discharge: a part of [`CHARGE`] or
/// [`DISCHARGE`] anywhere in it, or a stem of [`CHARGE_STEMS`] at its start
/// or right after a word of a battery or a store, a prefix of charging up
/// between them or not.
fn is_charge(x: &str) -> bool {
    CHARGE.iter().chain(DISCHARGE).any(|c| x.contains(c))
        || CHARGE_STEMS.iter().any(|s| {
            x.match_indices(s).any(|(at, _)| {
                let before = &x[..at];
                let before = CHARGE_UP
                    .iter()
                    .find_map(|p| before.strip_suffix(p))
                    .unwrap_or(before);
                before.is_empty() || CHARGE_AFTER.iter().chain(STORES).any(|b| before.ends_with(b))
            })
        })
}

/// Parts of words that name a charger, which draws energy.
const CHARGER: &[&str] = &[
    "charger",
    "chargeur",
    "lader",
    "laddare",
    "ladegerat",
    "cargador",
    "carregador",
    "caricator",
    "caricabatter",
    "ladowark",
    "nabijeck",
    "laturi",
    "latausase",
    "latauspist",
    "latauslait",
];

/// Whole words that name a vehicle, whose battery is no home storage, by
/// language: English, German, Dutch, Italian, Polish, Czech and Finnish
/// (car, EV, auto), German (PKW, Kfz), Spanish (coche), Portuguese
/// (carro), the Nordic languages (bil), Polish and Czech (the car's forms:
/// auta, autu, autem, v autě, w aucie…; vůz, vozu, ve voze…), Finnish (the
/// car's forms, [`AUTO_FORMS`]; the van's: paku, pakun…).
const VEHICLE_WORDS: &[&str] = &[
    "car", "cars", "ev", "evs", "bev", "phev", "auto", "autos", "pkw", "kfz", "coche", "coches", "carro",
    "carros", "bil", "bilen", "bilar", "biler", "bilens", "auta", "autu", "autem", "aute", "aucie", "auty",
    "autach", "autami", "autech", "vuz", "vozu", "voze", "vozem", "vozy", "auton", "autoa", "autolla",
    "autossa", "autoon", "autosta", "autolle", "autolta", "autona", "autot", "autojen", "autoja", "paku",
    "pakun", "pakua", "pakulla", "pakussa", "pakuun", "pakusta", "pakulle", "pakut",
];

/// The Finnish car's forms, which also end its compounds ("Hybridiauton",
/// "Henkilöauto", "Työsuhdeautolla").
const AUTO_FORMS: &[&str] = &[
    "auto", "auton", "autoa", "autolla", "autossa", "autoon", "autosta", "autolle", "autolta", "autona",
    "autot", "autojen", "autoja",
];

/// The words after Victron's "VE" (VE.Bus, VE.Direct, VE.Can, VE.Net,
/// VE.Smart), which names no vehicle.
const VICTRON_VE: &[&str] = &["bus", "direct", "can", "net", "smart"];

/// Parts of words that name a vehicle: English and French (vehicle,
/// véhicule, voiture), Spanish, Italian and Portuguese (vehículo, veicolo,
/// veículo, automobile, vettura, viatura), German and Czech (Fahrzeug,
/// Elektroauto, elektroauta), Dutch (voertuig), Polish (samochód, pojazd),
/// the Nordic languages (fordon, kjøretøy, køretøj, elbil), Czech
/// (vozidlo, elektromobil) and Finnish (ajoneuvo, sähköauto, pakettiauto,
/// sähköpaku), each in all its forms.
const VEHICLE: &[&str] = &[
    "vehic",
    "voiture",
    "veicol",
    "veicul",
    "vettur",
    "viatur",
    "automobil",
    "elektromobil",
    "fahrzeug",
    "elektroaut",
    "voertuig",
    "samochod",
    "pojazd",
    "fordon",
    "kjoretoy",
    "koretoj",
    "elbil",
    "vozidl",
    "ajoneuv",
    "sahkoauto",
    "pakettiauto",
    "sahkopaku",
];

/// Parts of words that name a bike, a scooter or a mower, whose battery is
/// no home storage either, by language: English (bike, bicycle, scooter,
/// mower), German (Fahrrad, Pedelec, Rasenmäher, Mähroboter), Dutch (fiets,
/// maaier), French (trottinette, tondeuse), Spanish, Portuguese and Italian
/// (bicicleta, patinete, trotinete, cortacésped, bicicletta, monopattino,
/// tosaerba), Polish (rower, hulajnoga, kosiarka), the Nordic languages
/// (elcykel, sparkcykel, sykkel, gräsklippare, gressklipper, plæneklipper),
/// Czech (koloběžka, sekačka) and Finnish (polkupyörä, sähköpyörä,
/// potkulauta, ruohonleikkuri).
const RIDDEN: &[&str] = &[
    "bike",
    "bicycl",
    "bicicl",
    "scooter",
    "mower",
    "fahrrad",
    "pedelec",
    "rasenmah",
    "rasenmaeh",
    "mahrobot",
    "maehrobot",
    "fiets",
    "maaier",
    "trottinet",
    "tondeuse",
    "patinet",
    "trotinet",
    "cortaces",
    "monopattin",
    "tosaerba",
    "rasaerba",
    "rower",
    "hulajnog",
    "kosiark",
    "elcykel",
    "sparkcyk",
    "sykkel",
    "grasklip",
    "gressklip",
    "plaeneklip",
    "kolobezk",
    "sekack",
    "polkupyor",
    "sahkopyor",
    "potkulau",
    "ruohonleik",
];

/// Whole words of the kind: the French "vélo", the Italian "bici".
const RIDDEN_WORDS: &[&str] = &["velo", "bici"];

/// Parts of words that name an appliance whose battery is no home storage
/// either: a robot vacuum (vacuum, Saugroboter, Staubsauger), a power tool
/// (Akkuschrauber, Werkzeug), a laptop and a phone (smartphone).
const APPLIANCE_BATTERY: &[&str] = &[
    "vacuum",
    "saugrobot",
    "staubsaug",
    "schrauber",
    "werkzeug",
    "laptop",
    "phone",
];

/// Whole words of the kind: a power tool, a drill, the German "Handy" (a
/// phone).
const APPLIANCE_BATTERY_WORDS: &[&str] = &["tool", "tools", "drill", "drills", "handy"];

/// Parts of words of consumption: "auto" before one is self-consumption
/// ("auto-consumo", "auto consommation"), no car.
const SELF_USE: &[&str] = &["consum", "consom"];

/// Parts of words that name a vehicle's charging point: a wallbox, an
/// EVSE, a charging station, post or point in German, Dutch and the Nordic
/// languages (Ladestation, Ladesäule, Ladepunkt, laadpaal, laadpunt,
/// laddbox, laddstolpe, ladeboks, ladestander).
const WALLBOX: &[&str] = &[
    "wallbox",
    "evse",
    "ladestation",
    "ladesaule",
    "ladesaeule",
    "ladepunkt",
    "laadpaal",
    "laadpunt",
    "laadstation",
    "laddbox",
    "laddstation",
    "laddstolp",
    "ladeboks",
    "ladestander",
];

/// Whether a word is of the home, the grid or a load, after a vehicle and
/// "to" ("Vehicle-to-grid") or run together with V2 ("V2Home").
fn home_grid_or_load(x: &str) -> bool {
    matches!(x, "home" | "house" | "grid" | "load")
}

/// The words of a text beside energy between a vehicle and the home, the
/// grid or a load: V2H, V2G, V2L or V2X written as one word ("V2H energy",
/// "v2g_total", "V2Home"; but "V2 L1", a phase, and a version's "v2"
/// beside a word, "Grid Energy v2", "Meter V2 Grid energy"), or a vehicle
/// to the home, the grid or a load ("Vehicle-to-grid energy"). None when
/// the text names none of them.
fn beside_vehicle_to(t: &str) -> Option<Vec<String>> {
    let mut named = false;
    let mut beside = Vec::new();
    for one in t.split(|c: char| !c.is_alphanumeric()) {
        let w = words(&[one]);
        let mut i = 0;
        while i < w.len() {
            if i + 2 < w.len()
                && w[i] == "v"
                && w[i + 1] == "2"
                && (matches!(w[i + 2].as_str(), "h" | "g" | "l" | "x") || home_grid_or_load(&w[i + 2]))
                && !w.get(i + 3).is_some_and(|n| digits(n))
            {
                named = true;
                i += 3;
            } else {
                beside.push(w[i].clone());
                i += 1;
            }
        }
    }
    let mut rest = Vec::new();
    let mut i = 0;
    while i < beside.len() {
        let x = beside[i].as_str();
        if i + 2 < beside.len()
            && (VEHICLE_WORDS.contains(&x) || VEHICLE.iter().any(|v| x.contains(v)))
            && beside[i + 1] == "to"
            && home_grid_or_load(&beside[i + 2])
        {
            named = true;
            i += 3;
        } else {
            rest.push(beside[i].clone());
            i += 1;
        }
    }
    named.then_some(rest)
}

/// Whole words of energy out of a vehicle beside V2H, V2G, V2L or V2X:
/// out, output, supplied, delivered.
const OUT_OF_VEHICLE: &[&str] = &["out", "output", "outputs", "supplied", "delivered"];

/// Phrases of energy into the grid or to it, in the languages read, beside
/// V2H, V2G, V2L or V2X: whole words one after another ("V2G Energie ins
/// Netz", "V2G énergie au réseau"). The English "to the grid" and the ones
/// [`RETURNED`] holds ("into the grid", verkkoon, till nätet, til nettet)
/// are read as they are.
const INTO_GRID: &[&[&str]] = &[
    &["ins", "netz"],
    &["in", "das", "netz"],
    &["ans", "netz"],
    &["naar", "het", "net"],
    &["au", "reseau"],
    &["a", "la", "red"],
    &["alla", "rete"],
    &["do", "sieci"],
    &["do", "site"],
    &["till", "natet"],
    &["til", "nettet"],
    &["into", "grid"],
    &["into", "the", "grid"],
];

/// Whether the words beside V2H, V2G, V2L or V2X ([`beside_vehicle_to`])
/// say energy out of the vehicle: a discharge ("V2H Entladeenergie"), out,
/// output, an export, exported, fed in or feed-in, supplied, delivered, to
/// the home, the house, the grid or a load ("V2H energy to home"), into the
/// grid or to it in the languages read ([`INTO_GRID`]: "V2G Energie ins
/// Netz"), from the car or the vehicle ("V2H energy from car"), or a word
/// of energy returned in the languages read ([`RETURNED`]: "V2G
/// Einspeisung", "V2G teruglevering").
fn out_of_vehicle(b: &[String]) -> bool {
    let at = |j: usize, f: &dyn Fn(&str) -> bool| b.get(j).is_some_and(|n| f(n));
    let home = |x: &str| home_grid_or_load(x) || x == "loads";
    let a_vehicle = |x: &str| VEHICLE_WORDS.contains(&x) || VEHICLE.iter().any(|v| x.contains(v));
    has_part(b, RETURNED, NOT_RETURNED)
        || INTO_GRID
            .iter()
            .any(|p| b.windows(p.len()).any(|w| w.iter().zip(*p).all(|(x, y)| x == y)))
        || (0..b.len()).any(|i| {
            let x = b[i].as_str();
            let the = at(i + 1, &|n| n == "the");
            is_discharge(x)
                || OUT_OF_VEHICLE.contains(&x)
                || x.starts_with("export")
                || matches!(x, "fed" | "feed") && at(i + 1, &|n| n == "in")
                || x == "to" && (at(i + 1, &home) || the && at(i + 2, &home))
                || x == "from" && (at(i + 1, &a_vehicle) || the && at(i + 2, &a_vehicle))
        })
}

/// Whether the words beside V2H, V2G, V2L or V2X say what the vehicle
/// gives the home: a word of energy out ([`out_of_vehicle`]), or none but
/// words of energy, a total, a unit (with "in" right before it) and
/// numbers ("V2H energy", "V2L total", "V2G energy kWh", "V2H Energie in
/// kWh"). Any other word beside it makes its energy drawn ("V2H Netzbezug",
/// "V2H Ladeenergie", "V2G energy from grid", "Quasar V2H energy").
fn vehicle_to_gives(b: &[String]) -> bool {
    let unit = |x: &str| UNIT_WORDS.contains(&x);
    out_of_vehicle(b)
        || (0..b.len()).all(|i| {
            let x = b[i].as_str();
            energy_word(x)
                || total_word(x)
                || unit(x)
                || digits(x)
                || x == "in" && b.get(i + 1).is_some_and(|n| unit(n))
        })
}

/// Whole words of electricity, beside the words that start as energy's
/// ([`energy_word`]).
const ELECTRICITY: &[&str] = &[
    "electricity",
    "electric",
    "electrical",
    "elec",
    "elektriciteit",
    "electricite",
    "electricidad",
    "eletricidade",
    "elettricita",
    "strom",
    "stroom",
    "prad",
    "el",
    "sahko",
    "elektrina",
];

/// Whether a word is of energy, a whole word: energy, Energie, energia,
/// energi, energii, or electricity ([`ELECTRICITY`]). A compound that goes
/// on after it is judged by its rest ("Energieexport" is out,
/// "Energieverbrauch" drawn).
fn energy_word(x: &str) -> bool {
    matches!(x, "energy" | "energie" | "energi" | "energia" | "energii") || ELECTRICITY.contains(&x)
}

/// Whole words of a total: total, Gesamt, Summe, totaal, totale, yhteensä,
/// the meter's lifetime…
const TOTALS: &[&str] = &[
    "total",
    "totals",
    "totaal",
    "totale",
    "totali",
    "totalt",
    "gesamt",
    "summe",
    "sum",
    "summa",
    "somme",
    "suma",
    "soma",
    "som",
    "lacznie",
    "laczna",
    "laczne",
    "calkowita",
    "calkowite",
    "calkowity",
    "calkowitej",
    "razem",
    "complessiva",
    "complessivo",
    "celkem",
    "celkova",
    "celkovy",
    "celkove",
    "yhteensa",
    "samlet",
    "overall",
    "lifetime",
];

/// Whether a word is of a total ([`TOTALS`]), or one word of a total and
/// energy ("Gesamtenergie", "Kokonaisenergia").
fn total_word(x: &str) -> bool {
    TOTALS.contains(&x)
        || WHOLE_STARTS
            .iter()
            .any(|s| x.strip_prefix(s).is_some_and(|r| r.is_empty() || energy_word(r)))
}

/// What the texts say of a vehicle as they are written, before their
/// words are made lower case.
#[derive(Debug, Clone, Copy)]
struct Written {
    /// Energy between a vehicle and the home ([`beside_vehicle_to`]).
    to: bool,
    /// Of it, what the vehicle gives the home, read in each text alone
    /// ([`vehicle_to_gives`]).
    gives: bool,
    /// The French and Spanish "VE" ([`ve`]).
    ve: bool,
}

impl Written {
    fn of(texts: &[&str]) -> Written {
        let beside: Vec<Vec<String>> = texts.iter().filter_map(|t| beside_vehicle_to(t)).collect();
        Written {
            to: !beside.is_empty(),
            gives: beside.iter().any(|b| vehicle_to_gives(b)),
            ve: ve(texts),
        }
    }
}

/// Whether a text names a vehicle by the French and Spanish "VE" (véhicule
/// électrique, vehículo eléctrico): a word of its own written in capitals
/// ("Charge batterie VE"), but not Victron's (beside "Victron" or one of
/// its words, "VE.Bus", "Victron VE battery charge"; [`VICTRON_VE`]), not
/// in a text written all in capitals ("NABÍJENÍ BATERIE VE SKLEPĚ", where
/// it is the Czech "ve", "in"), nor the Czech "ve" written small.
fn ve(texts: &[&str]) -> bool {
    texts.iter().any(|t| {
        let w: Vec<&str> = t
            .split(|c: char| !c.is_alphanumeric())
            .filter(|x| !x.is_empty())
            .collect();
        let victron = |x: &str| VICTRON_VE.contains(&x.to_lowercase().as_str());
        t.chars().any(char::is_lowercase)
            && !w.iter().any(|x| x.eq_ignore_ascii_case("victron"))
            && (0..w.len()).any(|i| {
                w[i] == "VE" && !w.get(i + 1).is_some_and(|n| victron(n)) && !(i >= 1 && victron(w[i - 1]))
            })
    })
}

/// Whether the words name a vehicle: a word of a vehicle ("auto" not
/// before a word of consumption, nor the English "auto" of an automatic
/// charge, "Battery charge auto", "Auto mode"), a Finnish compound that
/// ends in a form of "auto" ("Hybridiauton"), a plug-in hybrid ("ladattava
/// hybridi", "lataushybridi"), an electric van ("E-van", "Van battery",
/// but the Dutch "van", "of"), a word that runs on into a battery's, or in
/// Finnish into its charge's or a charger's ("Autobatterie", "Bilbatteri",
/// "Autoakku", "Autolataus"), a vehicle's charging point ("Wallbox",
/// "Borne de recharge"), the French and Spanish "VE", or energy between a
/// vehicle and the home ([`Written`]: "V2H"); and a bike, a scooter or a
/// mower ([`RIDDEN`]), a robot vacuum, a power tool, a laptop or a phone
/// ([`APPLIANCE_BATTERY`]), whose battery is no home storage either.
fn vehicle(w: &[String], written: Written) -> bool {
    let word = |i: usize| {
        let automatic = w[i] == "auto"
            && (i >= 1
                && matches!(
                    w[i - 1].as_str(),
                    "charge" | "charging" | "discharge" | "discharging"
                )
                || w.get(i + 1).is_some_and(|n| n == "mode"));
        VEHICLE_WORDS.contains(&w[i].as_str())
            && !automatic
            && !(matches!(w[i].as_str(), "auto" | "autos")
                && w.get(i + 1)
                    .is_some_and(|n| SELF_USE.iter().any(|s| n.starts_with(s))))
    };
    // The French "borne de recharge", "borne VE", "borne IRVE".
    let borne = |i: usize| {
        let recharge = |j: usize| w.get(j).is_some_and(|n| n.starts_with("recharg"));
        w[i] == "borne"
            && (recharge(i + 1)
                || w.get(i + 1).is_some_and(|n| n == "de") && recharge(i + 2)
                || w.get(i + 1).is_some_and(|n| matches!(n.as_str(), "ve" | "irve")))
    };
    let hybrid = |i: usize| {
        w[i] == "hybrid"
            && (i >= 1 && w[i - 1] == "plugin" || i >= 2 && w[i - 1] == "in" && w[i - 2] == "plug")
            || w[i].starts_with("hybridi") && i >= 1 && w[i - 1].starts_with("ladattav")
            || w[i].contains("lataushybrid")
    };
    let van = |i: usize| {
        w[i] == "van"
            && (i >= 1 && matches!(w[i - 1].as_str(), "e" | "electric")
                || w.get(i + 1).is_some_and(|n| {
                    matches!(n.as_str(), "battery" | "batteries")
                        || n.starts_with("charg")
                        || n.starts_with("discharg")
                }))
    };
    (0..w.len()).any(|i| word(i) || hybrid(i) || van(i) || borne(i))
        || has_word(w, RIDDEN_WORDS)
        || has_word(w, APPLIANCE_BATTERY_WORDS)
        || w.iter().any(|x| {
            VEHICLE.iter().any(|v| x.contains(v))
                || RIDDEN.iter().any(|r| x.contains(r))
                || APPLIANCE_BATTERY.iter().any(|a| x.contains(a))
                || WALLBOX.iter().any(|b| x.contains(b))
                || AUTO_FORMS.iter().any(|f| x.len() > f.len() && x.ends_with(f))
                || VEHICLE_WORDS
                    .iter()
                    .any(|v| x.strip_prefix(v).is_some_and(battery_or_its_charge_first))
        })
        || written.to
        || written.ve
}

/// Parts of words that name a period, by language: English, German,
/// Dutch, French, Spanish and Portuguese, Italian, Polish, the Nordic
/// languages, Czech.
const PERIOD: &[&[&str]] = &[
    &[
        "today",
        "daily",
        "yesterday",
        "hourly",
        "weekly",
        "monthly",
        "yearly",
        "annual",
        "lastreset",
    ],
    &[
        "heute",
        "gestern",
        "taglich",
        "taeglich",
        "tages",
        "woche",
        "monat",
        "jahrlich",
        "jaehrlich",
    ],
    &[
        "vandaag",
        "gisteren",
        "dagelijks",
        "maand",
        "wekelijks",
        "jaarlijks",
    ],
    &[
        "aujourd", "journ", "hebdo", "semaine", "mensuel", "annuel", "quotidi",
    ],
    &["diari", "semana", "mensual", "mensal"],
    &["giornal", "settiman", "mensil"],
    &["dzisiaj", "dobow", "tygod", "miesi", "roczn"],
    &[
        "vecka",
        "manad",
        "maned",
        "maaned",
        "tanaan",
        "kuukau",
        "viikko",
        "paivittai",
    ],
    &["tyden", "mesic"],
];

/// Words that hold a part of [`PERIOD`] and name no period: the weekend
/// ("Wochenendhaus"), Monday ("maandag").
const NOT_PERIOD: &[&str] = &["wochenend", "maandag"];

/// Whole words that name a period: "week", "Jahr", "mes".
const PERIOD_WORDS: &[&str] = &[
    "days", "week", "weeks", "month", "months", "year", "years", "jahr", "jaar", "mois", "hoy", "ayer",
    "mes", "ano", "hoje", "ontem", "oggi", "ieri", "mese", "anno", "rok", "uge", "uke", "idag", "igar",
    "daglig", "dagligt", "daglige", "dagliga", "dagligen", "dnes", "vcera", "denni", "anual",
];

/// A day or an hour, a period only after a word that makes it one ("per
/// day", "this hour", "du jour", "i dag"): alone, a day is as often a
/// tariff ("Day energy", "Afname dag"). So is the Swedish year ("i år",
/// "per år"), which reads as the Portuguese air ("Ar condicionado").
const DAY_OR_HOUR: &[&str] = &[
    "day", "dag", "tag", "jour", "dia", "giorno", "dzien", "hour", "stunde", "uur", "heure", "hora", "ora",
    "ar",
];

/// The words that make [`DAY_OR_HOUR`] a period.
const THIS_OR_PER: &[&str] = &[
    "this",
    "last",
    "per",
    "each",
    "past",
    "previous",
    "du",
    "par",
    "ce",
    "pro",
    "je",
    "dieser",
    "diesen",
    "letzte",
    "letzten",
    "deze",
    "dit",
    "vorige",
    "afgelopen",
    "del",
    "por",
    "al",
    "na",
    "za",
    "detta",
    "denna",
    "forra",
    "dette",
    "sidste",
    "i",
];

/// Parts of words that name a tariff: "Tariff 1", "Hochtarif", "tarief",
/// "taryfa".
const TARIFF: &[&str] = &["tarif", "tarief", "taryf"];

/// Whole words that mark a total as a tariff's share, beside [`TARIFF`]: a
/// day or a night, high and low tariffs, peak and off-peak.
const SHARE_WORDS: &[&str] = &[
    "day", "dag", "tag", "jour", "dia", "giorno", "dzien", "dzienna", "dzienny", "dzienne", "dziennej",
    "night", "nacht", "nuit", "nocna", "nocny", "nocne", "nocnej", "noche", "notte", "natt", "nat", "noc",
    "nocni", "noite", "ht", "nt", "peak", "offpeak", "onpeak", "pleines", "creuses",
];

/// Whole words that say more of a tariff, read so on a total that has a
/// tariff's mark: "Day rate", "Normaal tarief", "Off peak".
const SHARE_MORE: &[&str] = &[
    "rate", "zone", "strefa", "high", "low", "off", "on", "normal", "normaal", "dal", "piek", "hoog", "laag",
    "hoch", "nieder", "niedrig", "heures", "heure", "pleine", "creuse",
];

/// Whole words that say a total is of the whole: "Total energy",
/// "Gesamt", "Energy all phases", "Mains energy".
const WHOLE: &[&str] = &[
    "total",
    "totals",
    "totaal",
    "totale",
    "totali",
    "totalt",
    "gesamt",
    "summe",
    "sum",
    "summa",
    "somme",
    "suma",
    "soma",
    "som",
    "lacznie",
    "laczna",
    "laczne",
    "calkowita",
    "calkowite",
    "calkowity",
    "calkowitej",
    "razem",
    "complessiva",
    "complessivo",
    "celkem",
    "celkova",
    "celkovy",
    "celkove",
    "yhteensa",
    "samlet",
    "alt",
    "all",
    "whole",
    "combined",
    "overall",
    "three",
    "drei",
    "drie",
    "trois",
    "tre",
    "tres",
    "trzy",
    "tri",
    "phase",
    "phases",
    "fase",
    "fasen",
    "phasen",
    "fazy",
    "fas",
    "faser",
    "faze",
    "vaihe",
    "vaiheet",
    "mains",
    "main",
    "grid",
    "netz",
    "house",
    "home",
    "haus",
    "huis",
    "maison",
    "casa",
];

/// The start of one word that is of the whole when the rest of it tells
/// no energy from another ([`PLAIN`]): "Gesamtenergie", "Gesamtbezug",
/// "Kokonaisenergia".
const WHOLE_STARTS: &[&str] = &["gesamt", "kokonais"];

/// Whether a word says a total is of the whole ([`WHOLE`],
/// [`WHOLE_STARTS`]).
fn is_whole(w: &str) -> bool {
    WHOLE.contains(&w)
        || WHOLE_STARTS.iter().any(|s| {
            w.strip_prefix(s)
                .is_some_and(|r| r.is_empty() || PLAIN.contains(&r))
        })
}

/// The words for a phase before its letter or number: "phase", "fase",
/// "faza", "ph", the Swedish "fas", the Czech "fáze", the Finnish "vaihe",
/// and their plurals.
const PHASE_WORDS: &[&str] = &[
    "phase", "fase", "faza", "ph", "phases", "phasen", "fases", "fasen", "fazy", "fas", "faser", "faze",
    "vaihe", "vaiheet",
];

/// The same run together with its letter or number in an id ("phasea").
const PHASE_STARTS: &[&str] = &["phase", "fase", "faza", "faze", "vaihe", "fas"];

/// Whole words that tell no energy from another: energy and its units,
/// drawn and its words, small words between them ("Energy bought from
/// grid", "Total active energy", "Afname", "Verbrauch").
const PLAIN: &[&str] = &[
    // Energy and electricity, and their units.
    "energy",
    "energie",
    "energia",
    "energi",
    "energii",
    "electricity",
    "electric",
    "electrical",
    "elec",
    "elektriciteit",
    "electricite",
    "electricidad",
    "eletricidade",
    "elettricita",
    "strom",
    "stroom",
    "prad",
    "el",
    "sahko",
    "elektrina",
    "power",
    "k",
    "kw",
    "kwh",
    "wh",
    "mwh",
    "kilowatt",
    "kilowatts",
    "watt",
    "watts",
    "hour",
    "hours",
    // Drawn.
    "import",
    "imported",
    "imports",
    "consumption",
    "consumed",
    "consume",
    "delivered",
    "delivery",
    "used",
    "usage",
    "use",
    "drawn",
    "bought",
    "purchased",
    "bezug",
    "bezogen",
    "netzbezug",
    "verbrauch",
    "verbraucht",
    "gesamtverbrauch",
    "stromverbrauch",
    "verbruik",
    "verbruikt",
    "stroomverbruik",
    "afname",
    "afgenomen",
    "geleverd",
    "levering",
    "consommation",
    "consommee",
    "consomme",
    "importee",
    "soutiree",
    "soutirage",
    "consumo",
    "consumida",
    "consumido",
    "comprada",
    "comprado",
    "importada",
    "importado",
    "consumata",
    "consumi",
    "prelevata",
    "prelievo",
    "importata",
    "zuzycie",
    "pobrana",
    "pobor",
    "pobrano",
    "forbrug",
    "forbruk",
    "forbrukning",
    "kulutus",
    "kopt",
    "kobt",
    "spotreba",
    "odber",
    "odebrana",
    // What a meter's register is.
    "active",
    "act",
    "actif",
    "activa",
    "ativa",
    "attiva",
    "czynna",
    "aktiv",
    "cinna",
    "wirk",
    "wirkenergie",
    "real",
    "forward",
    "fwd",
    "positive",
    "pos",
    "meter",
    "counter",
    "zahler",
    "zaehler",
    "zahlerstand",
    "zaehlerstand",
    "meterstand",
    "reading",
    "value",
    "sensor",
    // Small words.
    "in",
    "from",
    "of",
    "the",
    "von",
    "vom",
    "aus",
    "der",
    "die",
    "das",
    "van",
    "het",
    "de",
    "uit",
    "du",
    "des",
    "la",
    "le",
    "del",
    "el",
    "da",
    "do",
    "di",
    "il",
    "z",
    "i",
    "ze",
    "fra",
    "fran",
];

/// A letter as these words write it: lower case, without its accent.
fn plain(c: char, out: &mut String) {
    let s = match c {
        'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'ą' => "a",
        'æ' => "ae",
        'ç' | 'ć' | 'č' => "c",
        'ď' => "d",
        'è' | 'é' | 'ê' | 'ë' | 'ę' | 'ě' => "e",
        'ì' | 'í' | 'î' | 'ï' => "i",
        'ł' | 'ľ' => "l",
        'ñ' | 'ń' | 'ň' => "n",
        'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' => "o",
        'ř' => "r",
        'ś' | 'š' => "s",
        'ß' => "ss",
        'ť' => "t",
        'ù' | 'ú' | 'û' | 'ü' | 'ů' => "u",
        'ý' | 'ÿ' => "y",
        'ź' | 'ż' | 'ž' => "z",
        _ => {
            out.push(c);
            return;
        }
    };
    out.push_str(s);
}

/// The words of the texts, lower case and without accents: split at every
/// character that is not a letter or a digit, where letters meet digits,
/// and where a lower-case letter meets an upper-case one.
fn words(texts: &[&str]) -> Vec<String> {
    let mut out = Vec::new();
    for t in texts {
        let mut w = String::new();
        let mut prev: Option<char> = None;
        for c in t.chars() {
            let cut = match prev {
                _ if !c.is_alphanumeric() => {
                    if !w.is_empty() {
                        out.push(std::mem::take(&mut w));
                    }
                    prev = None;
                    continue;
                }
                Some(p) => (p.is_lowercase() && c.is_uppercase()) || (p.is_alphabetic() != c.is_alphabetic()),
                None => false,
            };
            if cut && !w.is_empty() {
                out.push(std::mem::take(&mut w));
            }
            for l in c.to_lowercase() {
                plain(l, &mut w);
            }
            prev = Some(c);
        }
        if !w.is_empty() {
            out.push(w);
        }
    }
    out
}

/// Whether a part of the lists is in the words: inside a word, or from the
/// start of a word on across the next. A word that holds one of `not` is
/// passed over.
fn has_part(w: &[String], lists: &[&[&str]], not: &[&str]) -> bool {
    (0..w.len()).any(|i| {
        if not.iter().any(|f| w[i].contains(f)) {
            return false;
        }
        let from: String = w[i..].concat();
        lists
            .iter()
            .flat_map(|l| l.iter())
            .any(|s| w[i].contains(s) || from.starts_with(s))
    })
}

fn has_word(w: &[String], list: &[&str]) -> bool {
    w.iter().any(|x| list.contains(&x.as_str()))
}

/// Whole words that say energy went into or out of what is named: beside
/// a battery, its charge (in, input) or its discharge (out, output).
const IN_OUT: &[&str] = &["in", "input", "inputs", "out", "output", "outputs"];

/// Of [`IN_OUT`], the words of energy out.
const OUT: &[&str] = &["out", "output", "outputs"];

/// Parts of words that name a battery's discharge, of [`CHARGE`]'s.
const DISCHARGE: &[&str] = &[
    "discharg",
    "decharg",
    "entlad",
    "ontlad",
    "ontlaad",
    "urladd",
    "utlad",
    "aflad",
    "descarg",
    "descarreg",
    "scaric",
    "rozladow",
    "vybij",
    "purku",
    "purkau",
    "purett",
];

/// The starts of words that hold a part of [`DISCHARGE`] and name a drain,
/// no discharge: the Italian "scarico" ("Lavatrice scarico").
const NOT_DISCHARGE: &[&str] = &["scarico", "scarichi"];

/// Whether a word names a discharge ([`DISCHARGE`]; not a drain,
/// [`NOT_DISCHARGE`]).
fn is_discharge(x: &str) -> bool {
    DISCHARGE.iter().any(|d| x.contains(d)) && !NOT_DISCHARGE.iter().any(|n| x.starts_with(n))
}

/// The most letters after the stem of a discharge ([`DISCHARGE`]) in a
/// form of its word ("Discharged", "Entladungen", "descarregamento"),
/// fewer than a word of its own run together with it ("Purkupuhallin").
const DISCHARGE_FORM: usize = 6;

/// Whether a word is a discharge standing alone, in one of the forms of
/// its word ("Discharged", "Entladung", "déchargée", "rozładowanie"; after
/// a start of the whole, "Gesamtentladung"), or beginning a compound with a
/// word of energy ("Entladeenergie", "Entladungsenergie", "Purkuenergia"):
/// not a compound with another word ("Purkupuhallin", an exhaust fan),
/// nor a drain ([`NOT_DISCHARGE`]).
fn discharge_alone(x: &str) -> bool {
    let x = WHOLE_STARTS.iter().find_map(|s| x.strip_prefix(s)).unwrap_or(x);
    !NOT_DISCHARGE.iter().any(|n| x.starts_with(n))
        && DISCHARGE.iter().any(|d| {
            x.strip_prefix(d).is_some_and(|rest| {
                rest.len() <= DISCHARGE_FORM
                    || (0..=DISCHARGE_FORM).any(|k| rest.get(k..).is_some_and(|r| r.starts_with("energ")))
            })
        })
}

/// Whole words of a battery that name no brand or gateway, each written as
/// a word of its own: after one, a word of energy and "DC" may stand
/// before its import or export too ("Battery Energy Import", "Battery DC
/// import").
const BATTERY_WORDS: &[&str] = &[
    "battery",
    "batteries",
    "batterie",
    "batterien",
    "batterij",
    "akku",
    "accu",
    "batteri",
    "batterier",
    "akun",
    "akusto",
    "bateria",
    "batteria",
    "baterie",
    "akumulator",
];

/// Words that end as [`BATTERY_WORDS`] and name a brand of battery, which
/// needs a battery's word right before its import ("sonnenbatterie").
const BATTERY_BRANDS: &[&str] = &["sonnenbatterie"];

/// Whether the word at `j`, written as a word of its own, is a battery's own
/// word: one of [`BATTERY_WORDS`] or a word that ends in one
/// ("Thuisbatterij", "Hembatteri"), not a brand's, or a store of
/// electricity ("Hausspeicher").
fn own_battery_word(w: &[String], j: usize) -> bool {
    let x = w[j].as_str();
    BATTERY_WORDS.iter().any(|b| x.ends_with(b)) && !BATTERY_BRANDS.contains(&x) || is_store(w, j)
}

/// Whether the word at `i` of a text is a battery's own import or export:
/// a word of a battery right before it, numbers, "lifetime" and a total
/// between them or not ("Battery Import", "Battery 1 Lifetime Import",
/// "Powerwall battery import", "Battery Export"), and after a battery's
/// own word ([`BATTERY_WORDS`]) also a word of energy and "DC" ("Battery
/// Energy Import", "Battery DC import"); and nothing after it but words
/// that tell no energy from another. A place before it, a brand's or a
/// gateway's word before a word of energy, or any other word, makes it
/// none of the battery's ("Powerwall Site Import", "Powerwall Energy
/// Import", "sonnenBatterie Energy Import", "Battery AC import", "Battery
/// inverter grid import"). `starts` says which words begin a word as the
/// text writes it ("sonnenBatterie" has one, "sonnen").
fn own_import_or_export(w: &[String], starts: &[bool], i: usize) -> bool {
    if !(w[i].starts_with("import") || w[i].starts_with("export"))
        || !w[i + 1..]
            .iter()
            .all(|x| PLAIN.contains(&x.as_str()) || is_whole(x))
    {
        return false;
    }
    let mut energy_or_dc = false;
    for j in (0..i).rev() {
        let x = w[j].as_str();
        if digits(x) || TOTALS.contains(&x) {
            continue;
        }
        if x.starts_with("energ") || x == "dc" {
            energy_or_dc = true;
            continue;
        }
        return if energy_or_dc {
            starts[j] && own_battery_word(w, j)
        } else {
            battery_word(w, j)
        };
    }
    false
}

/// Which of a text's words ([`words`]) begin a word as the text writes it,
/// between characters that are no letters or digits.
fn written_starts(t: &str) -> Vec<bool> {
    t.split(|c: char| !c.is_alphanumeric())
        .flat_map(|one| (0..words(&[one]).len()).map(|k| k == 0))
        .collect()
}

/// Which words of the texts, read together, are a battery's own import or
/// export ([`own_import_or_export`]), each text read alone.
fn own_flows(texts: &[&str], per_text: &[Vec<String>]) -> Vec<bool> {
    texts
        .iter()
        .zip(per_text)
        .flat_map(|(t, w)| {
            let starts = written_starts(t);
            (0..w.len()).map(move |i| own_import_or_export(w, &starts, i))
        })
        .collect()
}

/// Parts of words that name a thing that draws, which makes a total no
/// battery's flow: those of [`DRAWS`] (a pump, a heater, a boiler, steam),
/// and a fan, a lamp and a dehumidifier, in the languages read (Lüfter,
/// Ventilator, puhallin, fläkt, vifte, ventilateur, ventilador, ventilatore;
/// Lampe, lampa, lamppu; Entfeuchter, Luftentfeuchter, avfuktare,
/// ilmankuivain).
const THINGS_THAT_DRAW: &[&str] = &[
    "lufter",
    "luefter",
    "ventilator",
    "puhallin",
    "flakt",
    "vifte",
    "ventilateur",
    "ventilador",
    "lamp",
    "dehumidif",
    "entfeucht",
    "avfukt",
    "ilmankuivai",
];

/// Whether the words name a thing that draws ([`DRAWS`], [`DRAWS_WORDS`],
/// [`THINGS_THAT_DRAW`]).
fn names_a_thing_that_draws(w: &[String]) -> bool {
    has_word(w, DRAWS_WORDS)
        || w.iter()
            .any(|x| DRAWS.iter().chain(THINGS_THAT_DRAW).any(|d| x.contains(d)))
}

/// Whole words of a loss, which is use: a total of one stays drawn.
const LOSS_WORDS: &[&str] = &[
    "loss", "losses", "tap", "perte", "pertes", "perdita", "perdite", "perdida", "perdidas",
];

/// Parts of words of a loss: Verlust, Verluste ("Ladeverlust"), förlust,
/// häviö.
const LOSS: &[&str] = &["verlust", "forlust", "havio"];

/// Whether the words name a loss ([`LOSS_WORDS`], [`LOSS`]), or "tap" (a
/// loss) ends a word after a charge ("ladetap", "ladningstap").
fn names_a_loss(w: &[String]) -> bool {
    has_word(w, LOSS_WORDS)
        || w.iter().any(|x| {
            LOSS.iter().any(|l| x.contains(l))
                || x.strip_suffix("tap")
                    .is_some_and(|r| !r.is_empty() && is_charge(r))
        })
}

/// A battery's charge or discharge, not a charger's: a word of charge
/// ("Total Battery Charge", [`is_charge`]), of energy in or out with
/// nothing after it but words that tell no energy from another ("Battery
/// energy in", "Battery input energy", as the Home Assistant Energy page
/// names a battery's two totals; but "Battery in garage"), the battery's
/// own import or export (`own`, [`own_import_or_export`]: "Battery
/// Import", "Battery Export"), or energy to the battery, from it, or from
/// it to the home ("Grid to battery energy", "Energy from battery",
/// "Battery to home energy"). None when the words name none, or name a
/// thing that draws (`draws`: "Speicherladepumpe", "Akku Ladepumpe"); else
/// whether it is what goes out of the battery, its discharge, its output
/// or its export.
fn battery_flow(w: &[String], own: &[bool], draws: bool) -> Option<bool> {
    if draws || !names_battery(w) {
        return None;
    }
    let charger = w.iter().any(|x| CHARGER.iter().any(|c| x.contains(c)));
    let battery_at = |j: usize| j < w.len() && battery_word(w, j);
    let toward = (0..w.len()).find_map(|i| {
        let to_battery = battery_at(i + 1) || w.get(i + 1).is_some_and(|n| n == "the") && battery_at(i + 2);
        let home = w
            .get(i + 1)
            .is_some_and(|n| matches!(n.as_str(), "home" | "house" | "load" | "loads"));
        match w[i].as_str() {
            "to" | "into" if to_battery => Some(false),
            "from" if to_battery => Some(true),
            "to" if i >= 1 && battery_at(i - 1) && home => Some(true),
            _ => None,
        }
    });
    let charge = w
        .iter()
        .any(|x| is_charge(x) && !CHARGER.iter().any(|c| x.contains(c)));
    let alone = |words: &[&str]| {
        !charger
            && (0..w.len()).any(|i| {
                words.contains(&w[i].as_str())
                    && w[i + 1..]
                        .iter()
                        .all(|x| PLAIN.contains(&x.as_str()) || is_whole(x))
            })
    };
    let own_flow = |export: bool| {
        !charger && (0..w.len()).any(|i| own[i] && w[i].starts_with(if export { "export" } else { "import" }))
    };
    if charge || alone(IN_OUT) || own_flow(false) || own_flow(true) {
        return Some(w.iter().any(|x| is_discharge(x)) || alone(OUT) || own_flow(true));
    }
    toward.filter(|_| !charger)
}

/// A home battery's charge or discharge ([`battery_flow`]), or a discharge
/// with no battery named that stands alone ([`discharge_alone`]) with no
/// thing that draws beside it (`draws`): "Discharged energy", "Total
/// discharge", "Entladung", as a battery monitor names it; a discharge is
/// never a load. A vehicle's battery is no home storage: what goes into it
/// is drawn ("Car battery in energy", "EV battery energy in").
fn stored(w: &[String], own: &[bool], written: Written, draws: bool) -> bool {
    !vehicle(w, written)
        && (battery_flow(w, own, draws).is_some() || !draws && w.iter().any(|x| discharge_alone(x)))
}

/// Words of a unit after "in" ("Energie in kWh"), which then names no
/// energy in.
const UNIT_WORDS: &[&str] = &["k", "m", "wh", "kwh", "mwh"];

/// What a vehicle gives the home (vehicle to home): energy out, never the
/// vehicle's use. A vehicle's, a wallbox's or a charger's discharge, a
/// battery named or not ("EV battery discharge energy", "Autobatterie
/// Entladung", "Wallbox discharged energy", "EV discharge energy"); its
/// battery's output or export ("EV battery energy out"); and energy
/// between a vehicle and the home that a word of energy out, or nothing but
/// words of energy, stands beside ([`Written`], [`vehicle_to_gives`]: "V2H
/// energy", "V2H Entladeenergie", while "V2H Netzbezug" and "V2H
/// Ladeenergie" are drawn).
fn vehicle_gives(w: &[String], own: &[bool], written: Written, draws: bool) -> bool {
    let has = |list: &[&str], x: &str| list.iter().any(|p| x.contains(p));
    let discharge = w.iter().any(|x| has(DISCHARGE, x));
    let charger = w.iter().any(|x| has(CHARGER, x));
    let vehicle = vehicle(w, written);
    (vehicle || charger) && discharge || vehicle && battery_flow(w, own, draws) == Some(true) || written.gives
}

fn digits(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_digit())
}

/// Whether a name holds a meter's mark for energy out, `A-` or `-A`
/// ("Energie A-" beside "Energie A+").
fn minus_a(texts: &[&str]) -> bool {
    texts.iter().any(|t| {
        t.split(|c: char| c.is_whitespace() || matches!(c, '(' | ')' | '[' | ']' | ',' | ':' | '/' | '_'))
            .any(|x| matches!(x.to_lowercase().as_str(), "a-" | "-a" | "a\u{2212}" | "\u{2212}a"))
    })
}

/// What a total counts, from its id and its name (`texts`) and its unit
/// as the device gives it (`unit`: "kWh", "MJ").
pub fn counts(texts: &[&str], unit: &str) -> Counts {
    let per_text: Vec<Vec<String>> = texts.iter().map(|t| words(&[t])).collect();
    let w = per_text.concat();
    let tariff = w.iter().any(|x| TARIFF.iter().any(|t| x.contains(t)));
    let day_or_hour = w
        .windows(2)
        .any(|p| THIS_OR_PER.contains(&p[0].as_str()) && DAY_OR_HOUR.contains(&p[1].as_str()));
    // A pump, a heater or a fan draws, whatever words of the sun, of a
    // generator or of a return its name holds.
    let draws = has_word(&w, DRAWS_WORDS) || w.iter().any(|x| DRAWS.iter().any(|d| x.contains(d)));
    // A battery's own import or export is its charge or discharge, and the
    // PV of a store of electricity ("PV-Speicher") names no energy out.
    let own = own_flows(texts, &per_text);
    let out: Vec<String> = (0..w.len())
        .filter(|&i| !own[i] && !(w[i] == "pv" && w.get(i + 1).is_some_and(|n| n.starts_with("speicher"))))
        .map(|i| w[i].clone())
        .collect();
    let returned = has_word(&out, RETURNED_WORDS)
        || per_text.iter().any(|t| out_or_received(t))
        || has_part(&out, RETURNED, NOT_RETURNED)
        || minus_a(texts);
    let returned_unless_draws =
        has_word(&out, RETURNED_WORDS_UNLESS_DRAWS) || has_part(&out, &[RETURNED_UNLESS_DRAWS], NOT_RETURNED);
    let written = Written::of(texts);
    // A thing that draws makes a total no battery's flow, and a loss is
    // use.
    let thing = names_a_thing_that_draws(&w);
    let loss = names_a_loss(&w);
    if heat_or_gas(&per_text, unit) {
        Counts::HeatOrGas
    } else if returned
        || (returned_unless_draws && !draws)
        || !loss && vehicle_gives(&w, &own, written, thing)
    {
        Counts::Returned
    } else if !loss && stored(&w, &own, written, thing) {
        Counts::Stored
    } else if !tariff && (has_word(&w, PERIOD_WORDS) || has_part(&w, PERIOD, NOT_PERIOD) || day_or_hour) {
        Counts::Period
    } else {
        Counts::Drawn
    }
}

/// A phase by its name, 0 to 2: A, B, C or 1, 2, 3.
fn phase_named(s: &str) -> Option<u8> {
    match s {
        "a" | "1" => Some(0),
        "b" | "2" => Some(1),
        "c" | "3" => Some(2),
        _ => None,
    }
}

/// A phase by the letters Italian and Spanish practice gives them, 0 to
/// 2: R, S, T, read only after a word for a phase ("Fase R").
fn phase_rst(s: &str) -> Option<u8> {
    match s {
        "r" => Some(0),
        "s" => Some(1),
        "t" => Some(2),
        _ => None,
    }
}

/// The phases the words name, 0 to 2, and the words that name them: `L1`,
/// `L2`, `L3` (`L123` and `L1-3` name more than one), and a word for a
/// phase before them ("Faza L1", "Ph L1"); "phase" (or "fase", "faza",
/// "ph", and "phases", "fasen"…) followed by A, B, C, 1, 2, 3 or R, S, T
/// ("Phase A-C" names more than one); "phasea", run together in an id.
fn phases_in(w: &[String]) -> (BTreeSet<u8>, Vec<String>) {
    let mut phases = BTreeSet::new();
    let mut marks = Vec::new();
    let mut i = 0;
    while i < w.len() {
        let x = w[i].as_str();
        let next = w.get(i + 1).map(String::as_str).unwrap_or_default();
        // `L` and its digits, then further digits ("L1-3"); a phase word and
        // its letter or digit, then more of the same kind ("Phase A-C").
        type Named = fn(&str) -> Option<u8>;
        type Found = (Vec<u8>, usize, fn(&str) -> bool, Named);
        let (found, end, more, named): Found = if x == "l" && digits(next) {
            match next
                .chars()
                .map(|c| phase_named(c.encode_utf8(&mut [0; 4])))
                .collect::<Option<Vec<u8>>>()
            {
                Some(found) => (found, i + 2, digits, phase_named),
                None => (Vec::new(), i + 1, digits, phase_named),
            }
        } else if PHASE_WORDS.contains(&x)
            && let Some((p, named)) = phase_named(next)
                .map(|p| (p, phase_named as Named))
                .or_else(|| phase_rst(next).map(|p| (p, phase_rst as Named)))
        {
            let kind: fn(&str) -> bool = if digits(next) {
                digits
            } else {
                |s| s.chars().all(char::is_alphabetic)
            };
            (vec![p], i + 2, kind, named)
        } else if let Some(p) = PHASE_STARTS
            .iter()
            .find_map(|prefix| x.strip_prefix(prefix).and_then(phase_named))
        {
            (vec![p], i + 1, |_| false, phase_named)
        } else {
            (Vec::new(), i + 1, |_| false, phase_named)
        };
        if found.is_empty() {
            i = end;
            continue;
        }
        phases.extend(found);
        // A word for a phase before `L1` is of its mark: "Faza L1".
        let begin = if x == "l" && i > 0 && PHASE_WORDS.contains(&w[i - 1].as_str()) {
            i - 1
        } else {
            i
        };
        marks.extend(w[begin..end].iter().cloned());
        let mut j = end;
        while let Some(m) = w.get(j).filter(|m| m.len() == 1 && more(m.as_str()))
            && let Some(p) = named(m)
        {
            phases.insert(p);
            marks.push(m.clone());
            j += 1;
        }
        i = j;
    }
    (phases, marks)
}

/// The phase a total or a measurement is of, 0 to 2, when its words name
/// one and only one: `L1`, `L2`, `L3`; "phase" (or "fase", "faza", "ph")
/// followed by A, B, C, 1, 2, 3 or R, S, T. A total that names more than
/// one ("Energy L1-L3", "L1+L2+L3") is of none: it is their whole.
pub fn phase(texts: &[&str]) -> Option<u8> {
    let mut phases = BTreeSet::new();
    for t in texts {
        phases.extend(phases_in(&words(&[t])).0);
    }
    match phases.len() {
        1 => phases.first().copied(),
        _ => None,
    }
}

/// The words that make a total a share of a whole: a phase's (one phase
/// named), or a tariff's (`Tariff 1`, `T2`, "Afname dag", "Night energy",
/// `HT`); none when it is no share.
fn share_marks(w: &[String]) -> Vec<String> {
    let (phases, marks) = phases_in(w);
    if phases.len() == 1 {
        return marks;
    }
    let mut marks = Vec::new();
    for (i, x) in w.iter().enumerate() {
        let tariff =
            TARIFF.iter().any(|t| x.contains(t)) || (x == "t" && w.get(i + 1).is_some_and(|n| digits(n)));
        if tariff || SHARE_WORDS.contains(&x.as_str()) {
            marks.push(x.clone());
        }
        if tariff && let Some(n) = w.get(i + 1).filter(|n| digits(n)) {
            marks.push(n.clone());
        }
    }
    if !marks.is_empty() {
        marks.extend(w.iter().filter(|x| SHARE_MORE.contains(&x.as_str())).cloned());
    }
    marks
}

/// A total of energy drawn as [`among`] weighs it.
struct Total {
    /// It is a phase's or a tariff's share.
    share: bool,
    /// It has a word of the whole, or names more than one phase.
    whole: bool,
    /// The words that tell its energy from another.
    rest: BTreeSet<String>,
}

impl Total {
    fn of(texts: &[&str]) -> Total {
        let w = words(texts);
        let marks = share_marks(&w);
        let (phases, phase_words) = phases_in(&w);
        let all_phases = phases.len() > 1;
        Total {
            share: !marks.is_empty(),
            whole: w.iter().any(|x| is_whole(x)) || all_phases,
            rest: w
                .iter()
                .filter(|x| {
                    !marks.contains(x)
                        && !(all_phases && phase_words.contains(x))
                        && !is_whole(x)
                        && !PLAIN.contains(&x.as_str())
                })
                .cloned()
                .collect(),
        }
    }
}

/// Whether `whole`, a device's total of energy drawn, is the whole of which
/// `part`, a total of another device's or of a part of it, is a share: it
/// is no share itself, it has a word of the whole ("Total Energy"), and the
/// two have the same other words. ESPHome's main device's "Total Energy"
/// is the whole of its sub-devices' "Energy" (three phases, or circuits it
/// sums); a main device's "Energy", with no word of the whole, is no whole
/// of them, and two circuits are two meters.
pub fn whole_of(whole: &[&str], part: &[&str]) -> bool {
    let (w, p) = (Total::of(whole), Total::of(part));
    !w.share && w.whole && w.rest == p.rest
}

/// Where a total of energy drawn stands among its device's totals of
/// energy drawn ([`among`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Among {
    /// The device's meter of this energy: counted.
    Meter,
    /// A phase's or a tariff's share of a total of the whole beside it,
    /// which is counted.
    Share,
    /// The same energy as another total of the device, which is counted.
    Same,
}

/// Where each of a device's totals of energy drawn stands (each given by
/// its name, or its id when it has none), so that the device's energy is
/// counted once.
///
/// What tells one energy from another is a total's words without those of
/// [`WHOLE`] and [`PLAIN`] and without the words that make it a share
/// (`L1`, "Phase A", `Tariff 1`, "dag", "night"). A share beside a total
/// that is no share with the same words is that total's share ("Energy
/// L1" beside "Total energy", "Afname dag" beside "Afname totaal", "Day
/// energy bought" beside "Total energy bought"); without one, each share is
/// a meter. Of the totals that are no shares, those with the same words
/// are one energy ("Energy" and "Total Energy" of a plug): the first with a
/// word of the whole is its meter, else the first. A total that names more
/// than one phase ("Energy L1-L3", "Summe L1+L2+L3") is a total of the
/// whole, its phases' words passed over. Totals with words of their own
/// ("Heat pump energy", "CT2 energy") are meters of their own.
pub fn among(totals: &[&[&str]]) -> Vec<Among> {
    among_after(totals, &[])
}

/// [`among`] for a device laid out before, `meters[i]` true when total `i`
/// was a meter then (false when it was not, or is new): what was counted
/// is counted still, so a meter goes on reading the counter it read when
/// the device lists more totals beside it.
///
/// An energy whose meter afresh was no meter then, while others of it were
/// ("Energy total" come beside "Energy L1", L2 and L3; "Total Energy"
/// beside "Energy"; "Afname totaal" beside "Afname dag" and "nacht"): when
/// its shares were counted, each of its shares is a meter and the totals
/// that are no shares are the same energy; else the first total that was
/// its meter stays so, the other totals are the same energy and the shares
/// its shares. Any other energy stands as afresh.
pub fn among_after(totals: &[&[&str]], meters: &[bool]) -> Vec<Among> {
    let all: Vec<Total> = totals.iter().map(|texts| Total::of(texts)).collect();
    let fresh: Vec<Among> = all
        .iter()
        .enumerate()
        .map(|(i, t)| {
            let same: Vec<usize> = (0..all.len())
                .filter(|j| !all[*j].share && all[*j].rest == t.rest)
                .collect();
            if t.share {
                return if same.is_empty() {
                    Among::Meter
                } else {
                    Among::Share
                };
            }
            let meter = same.iter().copied().find(|j| all[*j].whole).unwrap_or(same[0]);
            if meter == i { Among::Meter } else { Among::Same }
        })
        .collect();
    let was = |i: usize| meters.get(i).copied().unwrap_or(false);
    all.iter()
        .enumerate()
        .map(|(i, t)| {
            // The totals of this energy, those that were meters, and the one
            // that is its meter afresh.
            let energy: Vec<usize> = (0..all.len()).filter(|j| all[*j].rest == t.rest).collect();
            let then: Vec<usize> = energy.iter().copied().filter(|j| was(*j)).collect();
            let now = energy
                .iter()
                .copied()
                .find(|j| !all[*j].share && fresh[*j] == Among::Meter);
            match now {
                Some(m) if !then.is_empty() && !was(m) => {
                    if then.iter().any(|j| all[*j].share) {
                        if t.share { Among::Meter } else { Among::Same }
                    } else if i == then[0] {
                        Among::Meter
                    } else if t.share {
                        Among::Share
                    } else {
                        Among::Same
                    }
                }
                _ => fresh[i],
            }
        })
        .collect()
}

/// Of the parts of words of energy out ([`RETURNED`],
/// [`RETURNED_UNLESS_DRAWS`]), those that name a source of the energy, not
/// its direction: the sun, photovoltaics, a yield, generation and
/// production, in the languages read. Each is one of those lists' own.
const SOURCE: &[&str] = &[
    "produc",
    "yield",
    "photovolt",
    "erzeug",
    "ertrag",
    "opgewek",
    "opwek",
    "opbrengst",
    "produit",
    "genere",
    "produz",
    "generad",
    "generaci",
    "gerada",
    "gerado",
    "geraca",
    "prodott",
    "fotovolt",
    "produk",
    "produs",
    "generow",
    "tuott",
    "vyrob",
    "generat",
    "solar",
    "zonne",
];

/// Of the whole words of energy out ([`RETURNED_WORDS`]), those that name a
/// source: "PV".
const SOURCE_WORDS: &[&str] = &["pv"];

/// Of the words that tell no energy from another ([`PLAIN`]), those of
/// energy drawn or used: import, consumed, delivered, bought, Bezug,
/// Verbrauch, afname, in the languages read. Each is one of [`PLAIN`]'s
/// own.
const USE: &[&str] = &[
    "import",
    "imported",
    "imports",
    "consumption",
    "consumed",
    "consume",
    "delivered",
    "delivery",
    "used",
    "usage",
    "use",
    "drawn",
    "bought",
    "purchased",
    "bezug",
    "bezogen",
    "netzbezug",
    "verbrauch",
    "verbraucht",
    "gesamtverbrauch",
    "stromverbrauch",
    "verbruik",
    "verbruikt",
    "stroomverbruik",
    "afname",
    "afgenomen",
    "geleverd",
    "levering",
    "consommation",
    "consommee",
    "consomme",
    "importee",
    "soutiree",
    "soutirage",
    "consumo",
    "consumida",
    "consumido",
    "comprada",
    "comprado",
    "importada",
    "importado",
    "consumata",
    "consumi",
    "prelevata",
    "prelievo",
    "importata",
    "zuzycie",
    "pobrana",
    "pobor",
    "pobrano",
    "forbrug",
    "forbruk",
    "forbrukning",
    "kulutus",
    "kopt",
    "kobt",
    "spotreba",
    "odber",
    "odebrana",
];

/// Whether a word is one of energy drawn or used: of [`USE`], [`USED_WORDS`]
/// or starting as one of [`USED_STARTS`].
fn used_word(x: &str) -> bool {
    USE.contains(&x) || USED_WORDS.contains(&x) || USED_STARTS.iter().any(|s| x.starts_with(s))
}

/// A word of a total as [`out_words`] reads it.
struct OutWord {
    word: String,
    /// It is a word of energy out.
    out: bool,
    /// It says the energy's direction, not only its source ([`SOURCE`]).
    direction: bool,
}

/// The words of a total, each with whether it is a word of energy out by
/// the lists [`counts`] reads: a word that holds a part of [`RETURNED`]
/// (or of [`RETURNED_UNLESS_DRAWS`] where nothing that draws is named), a
/// word that such a part runs into from the start of a word before it
/// ("fed in", "to grid"), the "in" after a word of a feed ("Feed-in", "feed
/// in"), a word of [`RETURNED_WORDS`], "out" and "received" as
/// [`out_or_received`] reads them, and the `a` of a meter's `A-`; and
/// whether it says a direction, by a part that names no source
/// ([`SOURCE`], [`SOURCE_WORDS`]). A battery's own import or export and
/// the PV of "PV-Speicher" are none, as in [`counts`]. Each text is read
/// alone.
fn out_words(texts: &[&str]) -> Vec<OutWord> {
    let per_text: Vec<Vec<String>> = texts.iter().map(|t| words(&[t])).collect();
    let own = own_flows(texts, &per_text);
    let mut out = Vec::new();
    let mut at = 0;
    for (t, w) in texts.iter().zip(&per_text) {
        let draws = has_word(w, DRAWS_WORDS) || w.iter().any(|x| DRAWS.iter().any(|d| x.contains(d)));
        // Each word: of energy out, and of a direction.
        let mut marked = vec![(false, false); w.len()];
        let mark = |parts: &mut dyn Iterator<Item = &&str>, marked: &mut Vec<(bool, bool)>| {
            for s in parts {
                let direction = !SOURCE.contains(s);
                for i in 0..w.len() {
                    if NOT_RETURNED.iter().any(|f| w[i].contains(f)) {
                        continue;
                    }
                    let mut hit = |j: usize| {
                        marked[j].0 = true;
                        marked[j].1 |= direction;
                    };
                    if w[i].contains(s) {
                        hit(i);
                    }
                    if w[i..].concat().starts_with(s) {
                        let mut len = 0;
                        for (j, x) in w.iter().enumerate().skip(i) {
                            if len >= s.len() {
                                break;
                            }
                            len += x.len();
                            hit(j);
                        }
                    }
                }
            }
        };
        mark(&mut RETURNED.iter().flat_map(|l| l.iter()), &mut marked);
        if !draws {
            mark(&mut RETURNED_UNLESS_DRAWS.iter(), &mut marked);
        }
        let minus = minus_a(&[t]);
        for i in 0..w.len() {
            let x = w[i].as_str();
            let feed_in = x == "in" && i >= 1 && w[i - 1].contains("feed") && marked[i - 1].0;
            if SOURCE_WORDS.contains(&x) && RETURNED_WORDS.contains(&x) {
                marked[i].0 = true;
            } else if RETURNED_WORDS.contains(&x)
                || !draws && RETURNED_WORDS_UNLESS_DRAWS.contains(&x)
                || out_or_received_at(w, i)
                || minus && x == "a"
                || feed_in
            {
                marked[i] = (true, true);
            }
            let pv_store = x == "pv" && w.get(i + 1).is_some_and(|n| n.starts_with("speicher"));
            if own.get(at + i).copied().unwrap_or(false) || pv_store {
                marked[i] = (false, false);
            }
        }
        out.extend(
            w.iter()
                .cloned()
                .zip(marked)
                .map(|(word, (out, direction))| OutWord { word, out, direction }),
        );
        at += w.len();
    }
    out
}

/// Whether `returned`, a total [`counts`] gives as energy returned, and
/// `drawn`, a total of energy drawn of the same device, are one part's
/// energy out and in (each given by its name, or its id when it has none):
/// their words differ only by words of direction. Every word of the
/// returned total that the drawn one lacks is a word of energy out
/// ([`out_words`]), and the drawn total has at most one word of its own,
/// one that tells no energy from another or a total's ([`PLAIN`],
/// [`TOTALS`]: consumed, import, Bezug, from, total), so a place beside
/// the sun's word is no direction. A word of a source (the sun, PV, a
/// yield, generation, production: [`SOURCE`]) is no word of direction: a
/// returned total whose own words are only such words pairs only with a
/// drawn total whose own word is one of energy used ([`USE`]: consumed,
/// import, Bezug). "Energy Consumed" and "Energy Produced", "Grid import"
/// and "Grid export", "Energie Bezug" and "Energie Einspeisung", "Total
/// energy" and "Total energy returned", "Grid Consumption" and "Grid
/// Feed-in" are; "Grid import" and "Solar yield", "Grid energy" and "Solar
/// energy", "Energy" and "Solar Energy", "Total Power" and "Solar Power"
/// are not.
pub fn pairs(drawn: &[&str], returned: &[&str]) -> bool {
    let d: BTreeSet<String> = words(drawn).into_iter().collect();
    let r = out_words(returned);
    let rs: BTreeSet<&str> = r.iter().map(|x| x.word.as_str()).collect();
    let own: Vec<&String> = d.iter().filter(|x| !rs.contains(x.as_str())).collect();
    let theirs: Vec<&OutWord> = r.iter().filter(|x| !d.contains(&x.word)).collect();
    let sources_only = !theirs.is_empty() && theirs.iter().all(|x| !x.direction);
    theirs.iter().all(|x| x.out)
        && own.len() <= 1
        && own
            .iter()
            .all(|x| PLAIN.contains(&x.as_str()) || TOTALS.contains(&x.as_str()))
        && (!sources_only || own.first().is_some_and(|x| used_word(x)))
}

/// Whole words of a register that counts both ways in one: net, netto,
/// neto, neta, netta, nette, saldo. Read by [`net_of`] alone, never by
/// [`counts`].
const NET_WORDS: &[&str] = &["net", "netto", "neto", "neta", "netta", "nette", "saldo"];

/// The words of a total that tell its energy from another's: all but the
/// words that tell none ([`PLAIN`], [`TOTALS`]), its words of direction
/// (energy out, as [`pairs`] reads them, a source's kept), the words of a
/// register both ways ([`NET_WORDS`]) and numbers.
fn energy_words(texts: &[&str]) -> BTreeSet<String> {
    out_words(texts)
        .into_iter()
        .filter(|x| !(x.out && x.direction))
        .map(|x| x.word)
        .filter(|w| {
            !PLAIN.contains(&w.as_str())
                && !TOTALS.contains(&w.as_str())
                && !NET_WORDS.contains(&w.as_str())
                && !digits(w)
        })
        .collect()
}

/// Whether a total that counts both ways in one register (`net`) is the
/// same energy as a meter of energy drawn and one of energy returned that
/// pair ([`pairs`]): once the words of direction, of a register both ways
/// and those that tell no energy from another are set aside, its words are
/// the drawn meter's. "Net energy" and "Energy export" beside "Energy
/// import" and "Energy exported", "Grid net" beside "Grid import" and
/// "Grid export" are; "Solar energy" beside them is not.
pub fn net_of(net: &[&str], drawn: &[&str], returned: &[&str]) -> bool {
    pairs(drawn, returned) && energy_words(net) == energy_words(drawn)
}

/// Whether a power and a total share a word that tells their energy from
/// another's, words of power, of energy and numbers set aside ("PV1 Power"
/// and "Total PV Generation" share PV; "PV1 Power" and "Total Grid Sell"
/// share none).
pub fn shares_words(power: &[&str], total: &[&str]) -> bool {
    let of = |t: &[&str]| -> BTreeSet<String> {
        words(t)
            .into_iter()
            .filter(|w| {
                !PLAIN.contains(&w.as_str())
                    && !TOTALS.contains(&w.as_str())
                    && !digits(w)
                    && !POWER_STARTS.iter().any(|s| w.starts_with(s))
            })
            .collect()
    };
    !of(power).is_disjoint(&of(total))
}

/// For each of a device's meters of energy returned, in the device's order,
/// the meter of energy drawn it pairs with ([`pairs`]), by index into
/// `drawn`: each drawn meter pairs once, with the first returned meter
/// that can. Both lists hold meters only ([`among`] within each
/// direction), so a phase's or a tariff's share of a whole pairs with
/// none.
pub fn pair_up(drawn: &[&[&str]], returned: &[&[&str]]) -> Vec<Option<usize>> {
    let mut taken = vec![false; drawn.len()];
    returned
        .iter()
        .map(|r| {
            let j = (0..drawn.len()).find(|&j| !taken[j] && pairs(drawn[j], r))?;
            taken[j] = true;
            Some(j)
        })
        .collect()
}

/// Which way a total that [`counts`] gives as a battery's goes: `Some(true)`
/// for what goes out of the battery (its discharge, its output, its
/// export), `Some(false)` for what goes into it (its charge); `None` when
/// the total is no battery's charge or discharge. A power's words are read
/// the same ("Battery charge power", "Battery discharge power").
pub fn discharges(texts: &[&str], unit: &str) -> Option<bool> {
    if counts(texts, unit) != Counts::Stored {
        return None;
    }
    let per_text: Vec<Vec<String>> = texts.iter().map(|t| words(&[t])).collect();
    let w = per_text.concat();
    let own = own_flows(texts, &per_text);
    // A discharge that stands alone, with no battery named, goes out.
    Some(battery_flow(&w, &own, names_a_thing_that_draws(&w)).unwrap_or(true))
}

/// Whether a name names a home battery: a word of a battery or a store of
/// electricity, and no vehicle's, bike's or appliance's battery ("Battery
/// power", "Hausspeicher Leistung"; not "EV battery power").
pub fn names_a_battery(texts: &[&str]) -> bool {
    let w = words(texts);
    names_battery(&w) && !vehicle(&w, Written::of(texts))
}

/// Whether a total's words name a count of a period, which starts again at
/// its end ([`Counts::Period`]), whatever else they name: "Energy produced
/// today", "Battery charge today". A tariff's day ("Day energy") is none.
pub fn period(texts: &[&str]) -> bool {
    let w = words(texts);
    let tariff = w.iter().any(|x| TARIFF.iter().any(|t| x.contains(t)));
    let day_or_hour = w
        .windows(2)
        .any(|p| THIS_OR_PER.contains(&p[0].as_str()) && DAY_OR_HOUR.contains(&p[1].as_str()));
    !tariff && (has_word(&w, PERIOD_WORDS) || has_part(&w, PERIOD, NOT_PERIOD) || day_or_hour)
}

/// Whether a total that [`counts`] gives as heat or gas is a gas meter's:
/// its id or its name names the gas measured as [`counts`] reads it, by
/// the same phrases and parts of words ("Gas energy", "Gas consumption",
/// "Gasverbrauch", "Erdgas", "Consommation de gaz", "Zużycie gazu"). Every
/// other such total is a heat meter's: heat made or metered, district
/// heating's, and a total in MJ or GJ whose words name no gas ("Gas" alone
/// names none, as for [`counts`]).
pub fn names_gas(texts: &[&str]) -> bool {
    texts
        .iter()
        .any(|t| named_by(&words(&[t]), GAS_PARTS, GAS_PHRASES))
}

/// Watt-hours in one of an energy total's units as devices write them:
/// Wh, kWh, MWh, MJ (277.778 Wh) and GJ (277,777.78 Wh). None for another
/// unit.
pub fn watt_hours(unit: &str) -> Option<f64> {
    Some(match unit.trim() {
        "Wh" => 1.0,
        "kWh" => 1000.0,
        "MWh" => 1_000_000.0,
        "MJ" => 1_000_000.0 / 3600.0,
        "GJ" => 1_000_000_000.0 / 3600.0,
        _ => return None,
    })
}

/// Litres in one of a gas or water volume's units as devices write them: L,
/// m³ (1,000 L), ft³ (28.316846592 L), CCF (a hundred cubic feet,
/// 2,831.6846592 L) and US gallons (3.785411784 L). None for another unit.
pub fn litres(unit: &str) -> Option<f64> {
    Some(match unit.trim() {
        "L" | "l" => 1.0,
        "m³" | "m3" | "m^3" => 1000.0,
        "ft³" | "ft3" => FOOT3,
        "CCF" | "ccf" => 100.0 * FOOT3,
        "gal" => GALLON,
        _ => return None,
    })
}

/// Litres a minute in one of a flow's units as devices write them: m³/h,
/// L/h, L/min, ft³/min and US gallons a minute. None for another unit.
pub fn litres_a_minute(unit: &str) -> Option<f64> {
    Some(match unit.trim() {
        "m³/h" | "m3/h" => 1000.0 / 60.0,
        "L/h" | "l/h" => 1.0 / 60.0,
        "L/min" | "l/min" => 1.0,
        "ft³/min" | "ft3/min" => FOOT3,
        "gal/min" => GALLON,
        _ => return None,
    })
}

/// A cubic foot and a US gallon, in litres.
const FOOT3: f64 = 28.316_846_592;
const GALLON: f64 = 3.785_411_784;

/// A meter of what is no electricity, which a measurement beside its
/// totals may be of ([`meters_named`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Meter {
    Gas,
    Water,
    Heat,
}

/// Whole words of gas beside a measurement (a flow): gas, gaz, Polish
/// gazu, Finnish kaasu, Czech plyn.
const GAS_WORDS: &[&str] = &["gas", "gaz", "gazu", "kaasu", "kaasun", "plyn", "plynu"];

/// The starts of words of gas in a compound with a flow or a volume:
/// "Gasdurchfluss", "Gasdebiet", "Gasflöde", "Gasvolumen".
const GAS_STARTS: &[&str] = &[
    "gasdurch",
    "gasfluss",
    "gasdebiet",
    "gasflode",
    "gasflow",
    "gasvolum",
];

/// Whole words of water: water, Wasser, eau, agua, acqua, woda, vatten,
/// vand, vann, vesi, voda.
const WATER_WORDS: &[&str] = &[
    "water", "wasser", "eau", "agua", "acqua", "woda", "wody", "vatten", "vand", "vann", "vesi", "veden",
    "voda", "vody",
];

/// Parts of words, anywhere in them, that name water: "Warmwasser",
/// "Wassertemperatur", "Watertemperatuur", "Tapwater", "Varmvatten".
const WATER_PARTS: &[&str] = &["wasser", "water", "vatten"];

/// The starts of words of water in a compound: Danish "Vandtemperatur",
/// Norwegian "Vanntemperatur", Finnish "Vesimittari", "Vedenlämpötila",
/// Polish "Wodomierz", Czech "Vodoměr".
const WATER_STARTS: &[&str] = &["vand", "vann", "vesi", "veden", "wodo", "wodn", "vodo", "vodn"];

/// Whole words of heat beside a measurement, besides those of a heat
/// total ([`HEAT_MADE_PHRASES`], [`HEAT_METER_PHRASES`] and their parts,
/// which count too): Polish ciepło, Czech teplo, Finnish lämpö. Warm
/// water is no heat ("Ciepła woda", "Teplá voda").
const HEAT_WORDS: &[&str] = &["cieplo", "teplo", "lampo"];

/// The starts of words of heat or heating: heat, heating, thermal,
/// Wärme, Heizung, warmte, verwarming, chaleur, chauffage, thermique,
/// calor, calefacción, térmica, calore, riscaldamento, aquecimento,
/// cieplny, ogrzewanie, grzewczy, värme, varme, lämmitys, tepelný,
/// vytápění.
const HEAT_STARTS: &[&str] = &[
    "heat",
    "thermal",
    "warme",
    "waerme",
    "heiz",
    "warmte",
    "verwarm",
    "chaleur",
    "chauffage",
    "thermique",
    "calor",
    "calefac",
    "termic",
    "calore",
    "riscald",
    "aquecim",
    "ciepln",
    "ogrzew",
    "grzew",
    "varme",
    "lammit",
    "tepeln",
    "vytap",
];

/// The meters a measurement's words name, in the order of [`Meter`]: gas
/// by a word of gas or a gas total's ("Gas flow", "Gasdurchfluss", "Débit
/// gaz", "Erdgas"), water by a word of water ("Water flow",
/// "Wassertemperatur", "Température de l'eau", "Vedenlämpötila"), heat by
/// a word of heat or heating or a heat total's ("Heating flow", "Heizkreis
/// Volumen", "Fernwärme Durchfluss", "Heat meter volume"). Its id and its
/// name are read each alone; none, one or more may be named.
pub fn meters_named(texts: &[&str]) -> Vec<Meter> {
    let mut out = Vec::new();
    for t in texts {
        let w = words(&[t]);
        let gas = has_word(&w, GAS_WORDS)
            || w.iter().any(|x| GAS_STARTS.iter().any(|s| x.starts_with(s)))
            || named_by(&w, GAS_PARTS, GAS_PHRASES);
        let water = has_word(&w, WATER_WORDS)
            || w.iter().any(|x| {
                WATER_PARTS.iter().any(|s| x.contains(s)) || WATER_STARTS.iter().any(|s| x.starts_with(s))
            });
        let heat = has_word(&w, HEAT_WORDS)
            || w.iter().any(|x| HEAT_STARTS.iter().any(|s| x.starts_with(s)))
            || named_by(&w, HEAT_MADE_PARTS, HEAT_MADE_PHRASES)
            || named_by(&w, HEAT_METER_PARTS, HEAT_METER_PHRASES);
        for (named, m) in [(gas, Meter::Gas), (water, Meter::Water), (heat, Meter::Heat)] {
            if named && !out.contains(&m) {
                out.push(m);
            }
        }
    }
    out.sort_unstable();
    out
}

/// Phrases of heat power, by language, whole words one after another, the
/// last read from its start: "Heat power", "Thermal power", "Thermische
/// Leistung", "Puissance thermique", "Potencia térmica", "Potenza
/// termica", "Moc cieplna", "Tepelný výkon".
const HEAT_POWER_PHRASES: &[&[&str]] = &[
    &["heat", "power"],
    &["heating", "power"],
    &["thermal", "power"],
    &["thermische", "leistung"],
    &["thermisch", "vermogen"],
    &["warmte", "vermogen"],
    &["puissance", "thermique"],
    &["puissance", "calorifique"],
    &["potencia", "termica"],
    &["potencia", "calorifica"],
    &["potenza", "termica"],
    &["moc", "cieplna"],
    &["moc", "grzewcza"],
    &["termisk", "effekt"],
    &["tepelny", "vykon"],
];

/// Parts of words that name heat power in one word: "Wärmeleistung",
/// "Heizleistung", "Warmtevermogen", "Värmeeffekt", "Lämpöteho".
const HEAT_POWER_PARTS: &[&str] = &[
    "warmeleist",
    "waermeleist",
    "heizleist",
    "warmtevermogen",
    "varmeeffekt",
    "lampoteho",
];

/// Of the starts of words of electricity and of its power
/// ([`ELECTRICITY_STARTS`], [`ELECTRICITY_WORDS`]), those of its power,
/// which are a power's own words.
const POWER_STARTS: &[&str] = &[
    "power",
    "leistung",
    "puissance",
    "potenc",
    "potenz",
    "vermogen",
    "moc",
    "teho",
    "effekt",
];

/// The start of a word of the power a thing takes in, beside a heat power,
/// besides [`USED_WORDS`] and [`USED_STARTS`]: German "Aufnahme"
/// ("Leistungsaufnahme"). It is read for powers alone, never by [`counts`].
const POWER_TAKEN: &[&str] = &["aufnahm"];

/// Whether a power's words say it is a heat meter's heat power, as
/// [`counts`] reads heat beside other words: a phrase of heat power ("Heat
/// power", "Wärmeleistung", "Puissance thermique") with no word beside it
/// of electricity or of its use (electric, consumption, input, used,
/// Verbrauch, and for a power "Aufnahme": "Heat Power Consumption",
/// "Heating power input", "Electric heating power" and
/// "Heizleistungsaufnahme" are the electricity drawn for the heat), or the
/// heat a heat meter counts or district heating delivers ("Heat meter
/// power", "Fernwärme Leistung"), of which what is used is heat ("District
/// heating power consumption", "Fernwärme Leistung Verbrauch"), with no
/// word of electricity beside it ("Fernwärme Strom Leistung" is
/// electricity). A heat pump's power ("Heat pump power", "Wärmepumpe
/// Leistung") is none: it is the electricity the pump draws.
pub fn heat_power(texts: &[&str]) -> bool {
    let used =
        |x: &str| USED_WORDS.contains(&x) || USED_STARTS.iter().chain(POWER_TAKEN).any(|s| x.starts_with(s));
    let electricity = |x: &str| {
        ELECTRICITY_STARTS.iter().any(|s| x.starts_with(s)) && !POWER_STARTS.iter().any(|s| x.starts_with(s))
    };
    // Inside a compound with the heat power, only a word of use.
    let in_compound = |x: &str| USED_STARTS.iter().chain(POWER_TAKEN).any(|s| x.contains(s));
    texts.iter().any(|t| {
        let w = words(&[t]);
        let spans = |parts: &[&str], phrases: &[&[&str]]| -> Vec<(usize, usize)> {
            (0..w.len())
                .flat_map(|i| spans_at(&w, i, parts, phrases))
                .collect()
        };
        let inside = |spans: &[(usize, usize)], i: usize| spans.iter().any(|(a, b)| (*a..*b).contains(&i));
        // Heat power, beside no word of electricity or of use.
        let made = spans(HEAT_POWER_PARTS, HEAT_POWER_PHRASES);
        let heat_made = !made.is_empty()
            && !(0..w.len()).any(|i| {
                if inside(&made, i) {
                    in_compound(&w[i])
                } else {
                    used(&w[i]) || electricity(&w[i])
                }
            });
        // A heat meter's or district heating's heat, beside no word of
        // electricity.
        let metered = spans(HEAT_METER_PARTS, HEAT_METER_PHRASES);
        let heat_metered =
            !metered.is_empty() && !(0..w.len()).any(|i| !inside(&metered, i) && electricity(&w[i]));
        heat_made || heat_metered
    })
}

/// The kinds of things a person controls (a light, a switch, a valve, a
/// thermostat…): a device with a meter of gas, water or heat beside one is
/// that thing, never a meter.
const CONTROL_KINDS: &[&str] = &[
    "light",
    "plug",
    "switch",
    "valve",
    "thermostat",
    "radiator_valve",
    "air_conditioner",
    "heat_pump",
    "water_heater",
    "lock",
    "blind",
    "curtain",
    "shutter",
    "garage_door",
    "gate",
    "fan",
    "air_purifier",
    "humidifier",
    "dehumidifier",
    "siren",
    "alarm",
    "media_player",
    "ev_charger",
];

/// Whether a kind is of a thing a person controls ([`CONTROL_KINDS`]).
pub fn control_kind(kind: &str) -> bool {
    CONTROL_KINDS.contains(&kind)
}

/// The side of a heating circuit a temperature is of: the water going out
/// to the radiators or the floor, or the water coming back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Supply,
    Return,
}

/// Whole words of a circuit's supply: supply, forward, French départ,
/// Spanish and Portuguese ida, Norwegian tur, Finnish meno.
const SUPPLY_WORDS: &[&str] = &["supply", "forward", "depart", "ida", "tur", "meno"];

/// Phrases of a circuit's supply, as [`HEAT_POWER_PHRASES`]: "Flow
/// temperature".
const SUPPLY_PHRASES: &[&[&str]] = &[&["flow", "temp"]];

/// Parts of words, anywhere in them, of a circuit's supply: "Vorlauf",
/// "Heizungsvorlauf", "Aanvoer", "Impulsión", "Mandata", "Zasilanie",
/// "Framledning", "Fremløb", "Přívod".
const SUPPLY_PARTS: &[&str] = &[
    "vorlauf",
    "aanvoer",
    "impulsion",
    "mandata",
    "zasilan",
    "framledn",
    "fremlob",
    "privod",
];

/// The starts of words of a circuit's supply in a compound: Norwegian
/// "Turtemperatur", Finnish "Menovesi", "Menoveden", "Menolämpötila" (not
/// inside a word: "Returtemperatur" is a return's).
const SUPPLY_STARTS: &[&str] = &["turtemp", "menov", "menolamp"];

/// The starts of words of a circuit's return: return, retur, retour,
/// retorno, ritorno, Polish powrót, Finnish paluu, Czech zpátečka and
/// zpětný.
const RETURN_STARTS: &[&str] = &[
    "retur", "retour", "retorno", "ritorno", "powrot", "paluu", "zpet", "zpatec",
];

/// Parts of words, anywhere in them, of a circuit's return: "Rücklauf",
/// "Heizungsrücklauf".
const RETURN_PARTS: &[&str] = &["rucklauf", "ruecklauf"];

/// The side of a heating circuit a temperature's words name: its supply
/// ("Supply temperature", "Flow temperature", "Vorlauftemperatur",
/// "Température départ", "Temperatura di mandata") or its return ("Return
/// temperature", "Rücklauf", "Retourtemperatuur", "Temperatura powrotu");
/// none when they name neither or both ("Supply/return difference").
pub fn side(texts: &[&str]) -> Option<Side> {
    let w = words(texts);
    let supply = has_word(&w, SUPPLY_WORDS)
        || w.iter().any(|x| SUPPLY_STARTS.iter().any(|s| x.starts_with(s)))
        || named_by(&w, SUPPLY_PARTS, SUPPLY_PHRASES);
    let back = w.iter().any(|x| {
        RETURN_STARTS.iter().any(|s| x.starts_with(s)) || RETURN_PARTS.iter().any(|s| x.contains(s))
    });
    match (supply, back) {
        (true, false) => Some(Side::Supply),
        (false, true) => Some(Side::Return),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_split_as_people_write_them() {
        assert_eq!(words(&["YieldTotal"]), ["yield", "total"]);
        assert_eq!(
            words(&["energy_L1", "Energy L1"]),
            ["energy", "l", "1", "energy", "l", "1"]
        );
        assert_eq!(words(&["Energie Rücklieferung"]), ["energie", "rucklieferung"]);
        assert_eq!(words(&["PV1 energy"]), ["pv", "1", "energy"]);
        assert_eq!(words(&["phase_a"]), ["phase", "a"]);
        assert_eq!(words(&["Consumo diário"]), ["consumo", "diario"]);
        assert_eq!(
            words(&["Zużycie, Straße, Geração"]),
            ["zuzycie", "strasse", "geracao"]
        );
        assert_eq!(words(&["kWh"]), ["k", "wh"]);
    }

    #[test]
    fn drawn_energy_is_drawn() {
        for t in [
            "Energy",
            "Total energy",
            "Energy consumed tariff 1",
            "Energy delivered tariff 2",
            "Import active energy",
            "Netzbezug",
            "Gesamtverbrauch",
            "Zählerstand",
            "Stroomverbruik",
            "Consommation",
            "Energía consumida",
            "Energia pobrana",
            "Waschmaschine Energie",
            "Total power consumption",
            "Dishwasher energy",
            "Feeder 2 energy",
            "Battery charger energy",
            "E-bike battery",
        ] {
            assert_eq!(counts(&[t], "kWh"), Counts::Drawn, "{t}");
        }
    }

    #[test]
    fn a_day_alone_is_as_often_a_tariff() {
        // Two-tariff meters name their tariffs so; neither starts again.
        for t in [
            "Afname dag",
            "Afname nacht",
            "Day energy",
            "Night energy",
            "Energy day",
            "Energy day tariff",
            "Day rate",
            "Strom Tag",
            "Strom Nacht",
            "Tagestarif",
            "Consommation jour",
            "Consommation nuit",
            "Taryfa dzienna",
            "Taryfa nocna",
            "Zużycie dzienne",
            "Energía día",
            "Energia giorno",
        ] {
            assert_eq!(counts(&[t], "kWh"), Counts::Drawn, "{t}");
        }
        // A word before it makes it a day's count.
        for t in [
            "Énergie du jour",
            "Energy per day",
            "Energy this hour",
            "Energy last hour",
            "Förbrukning i dag",
            "Verbrauch pro Tag",
            "Consumo del día",
        ] {
            assert_eq!(counts(&[t], "kWh"), Counts::Period, "{t}");
        }
    }

    #[test]
    fn rooms_units_and_weekdays_name_no_period() {
        for t in [
            "Energia soggiorno",
            "Soggiorno",
            "Pokój dzienny",
            "Energi dagligstue",
            "Wochenendhaus",
            "Maandag",
            "Energy grid aggregate",
            "Watt hour meter",
            "Kilowatt hours",
        ] {
            assert_eq!(counts(&[t], "kWh"), Counts::Drawn, "{t}");
        }
    }

    #[test]
    fn energy_out_is_returned() {
        for t in [
            "energy_returned",
            "Energy Returned Tariff 1",
            "Return energy",
            "Energy produced",
            "Energy production total",
            "Exported energy",
            "Feed-in",
            "feedin_total",
            "Energy fed in",
            "Injection",
            "Energy to grid",
            "Total Energy Sold",
            "YieldTotal",
            "Total PV Energy",
            "PV1 energy",
            "Solar out",
            "Netzeinspeisung",
            "Einspeisung",
            "Rücklieferung",
            "Rueckspeisung",
            "Erzeugung",
            "PV-Ertrag",
            "Teruglevering",
            "Opgewekt",
            "Énergie injectée",
            "Énergie produite",
            "Énergie générée",
            "Energie generee",
            "Energía exportada",
            "Energía vertida",
            "Energía generada",
            "Generación",
            "Energia gerada",
            "Energia gerada total",
            "Geração",
            "Energia immessa",
            "Energia prodotta",
            "Energia generata",
            "Energia oddana",
            "Energia wygenerowana",
            "Produktion",
            "Výroba",
            "Reverse active energy",
            "Negative active energy",
        ] {
            assert_eq!(counts(&[t], "kWh"), Counts::Returned, "{t}");
        }
    }

    #[test]
    fn appliances_whose_names_hold_a_word_of_energy_out_draw() {
        // A fridge and cooling in Spanish and Portuguese hold "gerado",
        // "gerada" and "geração"; a media player "produc"; an awning and a
        // sunbed "zonne" and "solar".
        for t in [
            "Refrigerador",
            "Energía refrigerador",
            "Energia refrigerador",
            "Refrigeração",
            "Cámara refrigerada",
            "Refrigerator",
            "Reproductor",
            "Zonnescherm",
            "Zonnebank",
            "Solarium",
        ] {
            assert_eq!(counts(&[t], "kWh"), Counts::Drawn, "{t}");
        }
        // Beside a word of energy out, still energy out.
        assert_eq!(
            counts(&["Refrigerador energía exportada"], "kWh"),
            Counts::Returned
        );
    }

    #[test]
    fn a_battery_s_charge_and_discharge_are_stored() {
        for t in [
            "Total Battery Charge",
            "Total Battery Discharge",
            "Day Battery Charge",
            "battery_charging_energy",
            "Batterie Ladung",
            "Batterie Entladung",
            "Akku geladen",
            "Accu ontladen",
            "Carga batería",
            "Energia scaricata batteria",
            "Battery energy in",
            "Battery in energy",
            "Battery input energy",
            "Battery in total",
        ] {
            assert_eq!(counts(&[t], "kWh"), Counts::Stored, "{t}");
        }
        assert_ne!(counts(&["Battery energy out"], "kWh"), Counts::Drawn);
        // A battery charger draws; and so does a room's thing that a
        // battery is in.
        assert_eq!(counts(&["Battery charger input energy"], "kWh"), Counts::Drawn);
        assert_eq!(counts(&["Battery in garage energy"], "kWh"), Counts::Drawn);
        // Energy sent out of a battery to the grid is still energy out.
        assert_eq!(counts(&["Battery discharge to grid"], "kWh"), Counts::Returned);
        // A battery that is no home storage: a vehicle's, in the languages
        // read, whose charge is drawn; a UPS's stays stored.
        for t in [
            "Car battery in energy",
            "EV battery energy in",
            "Vehicle battery charge",
            "Electric vehicle battery input energy",
            "Autobatterie Ladung",
            "Fahrzeugbatterie geladen",
            "Auto accu opladen",
            "Batterie voiture charge",
            "Charge batterie véhicule",
            "Batería del coche carga",
            "Carga batería vehículo",
            "Carregamento bateria do carro",
            "Carica batteria auto",
            "Bilbatteri laddning",
            "Elbil batteri opladning",
            "Ładowanie akumulatora samochodu",
            "Nabíjení baterie vozidla",
            "Sähköauto akku lataus",
        ] {
            assert_eq!(counts(&[t], "kWh"), Counts::Drawn, "{t}");
        }
        for t in [
            "UPS battery output energy",
            "Home battery charge",
            "Batteriespeicher Ladung",
        ] {
            assert_eq!(counts(&[t], "kWh"), Counts::Stored, "{t}");
        }
        // What a vehicle's battery gives the home (vehicle to home), its
        // discharge or its output, is energy out, never the vehicle's use.
        for t in [
            "EV battery discharge energy",
            "Car battery discharge",
            "Vehicle battery output energy",
            "Autobatterie Entladung",
            "EV battery energy out",
            "Energia scaricata batteria auto",
            "Descarga batería del coche",
            "Rozładowanie akumulatora samochodu",
        ] {
            assert_eq!(counts(&[t], "kWh"), Counts::Returned, "{t}");
        }
    }

    /// "Auto" before a word of consumption is self-consumption, no car: a
    /// home battery's charge for it stays stored. A vehicle is also a PKW, a
    /// Kfz, an elektromobil, a vettura, a viatura or a plug-in hybrid. Finnish
    /// names a battery (akku, akun) and its charge and discharge (lataus,
    /// purku), and a charger (laturi) draws.
    #[test]
    fn self_consumption_is_no_car_and_more_vehicles_and_charges_are_read() {
        for t in [
            "Carga batería auto-consumo",
            "Carica batteria auto consumo",
            "Carga batería autoconsumo",
            "Akun lataus",
            "Akku lataus",
            "Akun purku",
            "Akkujen purkaus",
        ] {
            assert_eq!(counts(&[t], "kWh"), Counts::Stored, "{t}");
        }
        for t in [
            "PKW Batterie Ladung",
            "Kfz Batterie Ladung",
            "Nabíjení baterie elektromobilu",
            "Carica batteria vettura",
            "Carregamento bateria viatura",
            "Plug-in hybrid battery charge",
            "Sähköauto akku lataus",
            "Akun laturi energia",
            "Akkulaturi",
        ] {
            assert_eq!(counts(&[t], "kWh"), Counts::Drawn, "{t}");
        }
        assert_eq!(counts(&["Sähköauton akun purku"], "kWh"), Counts::Returned);
    }

    /// A car's or a van's battery in Finnish, Polish and Czech, by the
    /// forms those languages give a vehicle (the car's "auton", "autoa",
    /// "autolla", "autossa" and its compounds, the van's "paku" and
    /// "pakun", "pakettiauto", the electric car's and van's forms; "auta",
    /// "samochodu", "vozu", "vozidla"): its charge is drawn and its
    /// discharge returned, while a home battery's charge and discharge stay
    /// stored.
    #[test]
    fn a_vehicle_s_battery_is_read_in_the_forms_finnish_polish_and_czech_give_it() {
        for t in [
            "Auton akun lataus",
            "Auton akku lataus",
            "Autoa lataus akku",
            "Autolla akun lataus",
            "Autossa akku lataus",
            "Autoakun lataus",
            "Autoakku lataus",
            "Autolataus akku",
            "Pakun lataus",
            "Pakun akun lataus",
            "Paku akku lataus",
            "Sähköpakun lataus",
            "Sähköpakun akun lataus",
            "Pakettiauton akun lataus",
            "Sähköautoa akku lataus",
            "Ładowanie akumulatora auta",
            "Ładowanie akumulatora samochodu",
            "Nabíjení baterie auta",
            "Nabíjení baterie vozu",
            "Nabíjení baterie vozidla",
        ] {
            assert_eq!(counts(&[t], "kWh"), Counts::Drawn, "{t}");
        }
        for t in [
            "Auton akun purku",
            "Pakun akun purku",
            "Pakettiauton akun purku",
            "Vybíjení baterie auta",
            "Vybíjení baterie vozu",
            "Rozładowanie akumulatora auta",
        ] {
            assert_eq!(counts(&[t], "kWh"), Counts::Returned, "{t}");
        }
        for t in ["Akun lataus", "Akku lataus", "Akun purku", "Akkujen purkaus"] {
            assert_eq!(counts(&[t], "kWh"), Counts::Stored, "{t}");
        }
    }

    /// What a vehicle gives the home with no word of a battery is energy
    /// out: a vehicle's, a wallbox's or a charger's discharge, and a word
    /// of vehicle to home, to the grid or to a load (V2H, V2G, V2L) with a
    /// word of energy out or nothing but words of energy beside it. What
    /// they charge stays drawn, and a wallbox's battery is the vehicle's, no
    /// home storage.
    #[test]
    fn a_vehicle_s_discharge_to_the_home_is_returned_with_no_word_of_a_battery() {
        for t in [
            "Wallbox discharged energy",
            "EV discharge energy",
            "Vehicle discharged energy",
            "V2H energy",
            "V2G energy",
            "V2L energy",
            "v2h_discharge_energy",
            "V2H discharged energy",
            "V2H battery discharge",
            "Vehicle to home energy",
            "Vehicle-to-grid energy",
            "Car discharge energy",
            "Charger discharged energy",
            "Wallbox Entladung",
            "Fahrzeug Entladung",
            "Ladestation Entladung",
            "Auton purku",
            "Laadpaal ontladen",
        ] {
            assert_eq!(counts(&[t], "kWh"), Counts::Returned, "{t}");
        }
        for t in [
            "Wallbox energy",
            "Wallbox charged energy",
            "EV charging energy",
            "V2H charged energy",
            "V2G charging energy",
            "V2H battery charge",
            "V2G imported energy",
            "V2H energy in",
            "Wallbox battery charge",
            "EVSE energy",
            "Ladestation Ladung",
            "Meter V2 L1 energy",
        ] {
            assert_eq!(counts(&[t], "kWh"), Counts::Drawn, "{t}");
        }
    }

    /// Beside V2H, V2G or V2L, energy into the vehicle is drawn in every
    /// word of it: its charge in German, Dutch and the Nordic languages
    /// (Lade-, laad-, ladd-, lading), a charger, energy used, consumed,
    /// drawn or bought, from the grid, or to the vehicle, none of them a
    /// word of energy out. "In" before a unit names none, so "V2H Energie in
    /// kWh" is what the vehicle gives.
    #[test]
    fn a_vehicle_s_charge_beside_v2h_is_drawn_in_every_word_of_it() {
        for t in [
            "V2H Ladeenergie",
            "V2H Ladevorgang Energie",
            "V2G laadenergie",
            "V2G laadsessie energie",
            "V2H laddad energi",
            "V2G laddenergi",
            "V2G lading",
            "V2H energy consumed",
            "V2H energy used",
            "V2H energy drawn",
            "V2G energy bought",
            "V2G energy from grid",
            "V2G energy from the grid",
            "Grid to V2H energy",
            "V2H energy to car",
            "EV charger V2H energy",
            "V2H Verbrauch",
            "V2H energy in",
        ] {
            assert_eq!(counts(&[t], "kWh"), Counts::Drawn, "{t}");
        }
        for t in [
            "V2H Entladeenergie",
            "V2G ontlaadenergie",
            "V2H urladdad energi",
            "V2G utlading",
            "V2H Energie",
            "V2H Energie in kWh",
            "V2H energy (in kWh)",
            "V2H energy from car",
        ] {
            assert_eq!(counts(&[t], "kWh"), Counts::Returned, "{t}");
        }
        // The same words of a charge name a home battery's.
        for t in [
            "Batterie Ladeenergie",
            "Batterie Entladeenergie",
            "Accu laadenergie",
            "Thuisaccu ontlaadenergie",
            "Batteri laddad energi",
            "Batteri lading",
        ] {
            assert_eq!(counts(&[t], "kWh"), Counts::Stored, "{t}");
        }
    }

    /// V2H, V2G, V2L and V2X are read only written as one word ("V2H",
    /// "v2g_energy", "V2Home"), never from a version's "v2" beside a word of
    /// the grid, the house or a load, nor across an id and a name read
    /// together.
    #[test]
    fn a_version_s_v2_beside_grid_house_or_load_is_no_vehicle_to_home() {
        for t in [
            &["grid_energy_v2", "Grid Energy v2"][..],
            &["house_load_v2", "House Load V2"],
            &["load_energy_v2", "Load energy v2"],
            &["load_v2", "Load v2"],
            &["Plug V2 Load energy"],
            &["Meter V2 Grid energy"],
            &["Plug V2 Home office energy"],
            &["EM v2 House energy"],
            &["PZEM V2 Load energy"],
            &["Meter V2 L1 energy"],
        ] {
            assert_eq!(counts(t, "kWh"), Counts::Drawn, "{t:?}");
        }
        for t in [
            &["v2h_energy", "V2H energy"][..],
            &["V2Home energy"],
            &["V2G-Energie"],
            &["v2l_total"],
            &["V2X discharge energy"],
            &["Vehicle to home energy"],
        ] {
            assert_eq!(counts(t, "kWh"), Counts::Returned, "{t:?}");
        }
    }

    /// A vehicle in more of its forms: the Czech "elektroauta", the
    /// Finnish compounds that end in a form of "auto" (hybridiauto,
    /// henkilöauto, työsuhdeauto) and the plug-in hybrid (ladattava
    /// hybridi, lataushybridi), the Czech and Polish locatives (v autě, w
    /// aucie), the French and Spanish "VE" written in capitals (but
    /// Victron's VE.Bus and VE.Direct, and the Czech "ve", "in"), and the
    /// English "van" beside a word of an electric van or of its battery
    /// (but the Dutch "van", "of").
    #[test]
    fn a_vehicle_is_read_in_more_of_its_forms() {
        for t in [
            "Nabíjení baterie elektroauta",
            "Hybridiauton akun lataus",
            "Henkilöauton akun lataus",
            "Työsuhdeauton akun lataus",
            "Ladattavan hybridin akun lataus",
            "Lataushybridin akun lataus",
            "Nabíjení baterie v autě",
            "Ładowanie akumulatora w aucie",
            "Charge batterie VE",
            "Batería VE carga",
            "Van battery charge",
            "E-van battery charging energy",
            "Electric van battery charge",
        ] {
            assert_eq!(counts(&[t], "kWh"), Counts::Drawn, "{t}");
        }
        for t in ["Hybridiauton akun purku", "Vybíjení baterie elektroauta"] {
            assert_eq!(counts(&[t], "kWh"), Counts::Returned, "{t}");
        }
        for t in [
            "VE.Bus battery charge",
            "VE.Direct battery discharge",
            "Nabíjení baterie ve sklepě",
            "Lading van batterij",
            "Laden van de accu",
            "Akun lataus",
        ] {
            assert_eq!(counts(&[t], "kWh"), Counts::Stored, "{t}");
        }
    }

    /// A bike's, a scooter's or a mower's battery is no home storage
    /// either: its charge is drawn, in the languages read.
    #[test]
    fn a_bike_s_a_scooter_s_or_a_mower_s_battery_is_no_home_storage() {
        for t in [
            "E-bike battery charging energy",
            "E-scooter battery charge",
            "E-Bike Akku Ladung",
            "Fahrrad Akku laden",
            "Pedelec Akku Ladung",
            "Rasenmäher Akku Ladung",
            "Mähroboter Akku Ladung",
            "Robot mower battery charge",
            "Automower battery charge",
            "Fiets accu opladen",
            "Robotmaaier accu laden",
            "Batterie vélo charge",
            "Trottinette batterie charge",
            "Tondeuse batterie charge",
            "Batería bicicleta carga",
            "Carga batería patinete",
            "Carica batteria bici",
            "Monopattino batteria carica",
            "Ładowanie akumulatora roweru",
            "Ładowanie akumulatora hulajnogi",
            "Nabíjení baterie koloběžky",
            "Nabíjení baterie sekačky",
            "Elcykel batteri laddning",
            "Gräsklippare batteri laddning",
            "Elsykkel batteri lading",
            "Polkupyörän akun lataus",
            "Sähköpyörän akku lataus",
            "Ruohonleikkurin akun lataus",
        ] {
            assert_eq!(counts(&[t], "kWh"), Counts::Drawn, "{t}");
        }
        for t in ["Home battery charge", "Akun lataus", "Hausbatterie Ladung"] {
            assert_eq!(counts(&[t], "kWh"), Counts::Stored, "{t}");
        }
    }

    /// A home battery's totals in the forms its makers give them: its
    /// import (its charge), energy to it or from it, a store of
    /// electricity named with no word of a battery (Hausspeicher,
    /// Powerwall, LUNA2000), "auto" after its charge (automatic, no car),
    /// and a discharge with no battery named, which is never a load. A bare
    /// store's, a water or heat store's charge, a pump's discharge and a
    /// charge alone stay drawn.
    #[test]
    fn a_home_battery_s_totals_are_stored_in_the_forms_its_makers_give_them() {
        for t in [
            "Battery Import",
            "Powerwall battery import",
            "Battery 1 Lifetime Import",
            "Battery imported energy",
            "Battery to home energy",
            "Grid to battery energy",
            "Energy into battery",
            "Energy from battery",
            "Battery charge auto",
            "Speicher Entladung",
            "Hausspeicher Ladung",
            "Stromspeicher Entladung",
            "Powerwall charge",
            "Powerwall discharge",
            "LUNA2000 total charge",
            "LUNA2000 total discharge",
            "Discharged energy",
            "SmartShunt discharged energy",
            "Total discharge",
            "Quasar discharged energy",
            "Énergie déchargée",
        ] {
            assert_eq!(counts(&[t], "kWh"), Counts::Stored, "{t}");
        }
        // A vehicle's charging point's discharge is what the vehicle gives.
        for t in ["Borne de recharge énergie déchargée", "V2X discharge energy"] {
            assert_eq!(counts(&[t], "kWh"), Counts::Returned, "{t}");
        }
        for t in [
            "Speicher Ladung",
            "Warmwasserspeicher Ladung",
            "Warmwasser Speicher Ladung",
            "Pufferspeicher Ladung",
            "Nachtspeicher Ladung",
            "Speicherofen Ladung",
            "Discharge pump energy",
            "Battery charger import energy",
            "Borne de recharge énergie",
            "Charged energy",
            "Total charge",
        ] {
            assert_eq!(counts(&[t], "kWh"), Counts::Drawn, "{t}");
        }
    }

    /// A grid's import beside a battery is the home's, drawn ("Battery
    /// inverter grid import"), while the battery's own import is its charge;
    /// and the Italian "scarico", a drain, is no discharge.
    #[test]
    fn a_grid_s_import_beside_a_battery_and_a_drain_are_no_battery_s() {
        for t in [
            "Battery inverter grid import",
            "Battery inverter grid import energy",
            "Batterie Wechselrichter Netz Import",
            "Lavatrice scarico",
            "Scarico energia",
        ] {
            assert_eq!(counts(&[t], "kWh"), Counts::Drawn, "{t}");
        }
        for t in ["Battery Import", "Energia scaricata", "Scarica totale"] {
            assert_eq!(counts(&[t], "kWh"), Counts::Stored, "{t}");
        }
    }

    /// "Akun", the Finnish battery's own form, names a battery anywhere in
    /// a word: a home battery's compounds are stored, and a van's "pakun",
    /// a vehicle's word, keeps its charge drawn and its discharge returned.
    #[test]
    fn akun_names_a_battery_anywhere_in_a_word() {
        for t in [
            "Kotiakun lataus",
            "Varaakun lataus",
            "Aurinkoakun lataus",
            "Litiumakun lataus",
            "Kotiakun purku",
            "Lisäakun purku",
            "Akun lataus",
        ] {
            assert_eq!(counts(&[t], "kWh"), Counts::Stored, "{t}");
        }
        for t in ["Pakun lataus", "Pakun akun lataus", "Sähköpakun lataus"] {
            assert_eq!(counts(&[t], "kWh"), Counts::Drawn, "{t}");
        }
        assert_eq!(counts(&["Pakun akun purku"], "kWh"), Counts::Returned);
    }

    /// Beside V2H, V2G, V2L or V2X a word of energy out decides: with one,
    /// or with nothing beside it but words of energy, a total, a unit
    /// ("in" right before it) and numbers, the total is what the vehicle
    /// gives; any other word makes it drawn, in every language read.
    #[test]
    fn beside_v2h_a_word_of_energy_out_decides() {
        for t in [
            "V2H Netzbezug",
            "V2H Bezug",
            "V2H Energie aus dem Netz",
            "V2G Netzentnahme",
            "V2G afname",
            "V2G énergie soutirée",
            "V2G energía de la red",
            "V2G energia dalla rete",
            "V2G ostettu",
            "V2G köpt energi",
            "V2G zakup",
            "V2G nákup",
            "V2H energy into car",
            "V2H Energie ins Auto",
            "V2H Ladeenergie",
            "V2H energy consumed",
            "V2G energy from grid",
            "Quasar V2H energy",
            "Meter V2 L1 energy",
        ] {
            assert_eq!(counts(&[t], "kWh"), Counts::Drawn, "{t}");
        }
        for t in [
            "V2H energy",
            "V2H Energie",
            "V2H Energie in kWh",
            "V2L total",
            "V2G energy kWh",
            "V2H Entladeenergie",
            "V2H discharged energy",
            "V2G export",
            "V2G Einspeisung",
            "V2H energy to home",
            "V2H energy from car",
            "V2L output energy",
        ] {
            assert_eq!(counts(&[t], "kWh"), Counts::Returned, "{t}");
        }
        // As ESPHome gives them, its id beside its name.
        assert_eq!(
            counts(&["grid_energy_v2", "Grid Energy v2"], "kWh"),
            Counts::Drawn
        );
        assert_eq!(counts(&["v2h_netzbezug", "V2H Netzbezug"], "kWh"), Counts::Drawn);
        assert_eq!(counts(&["v2h_energy", "V2H energy"], "kWh"), Counts::Returned);
    }

    /// An import or an export is a battery's own only with a word of a
    /// battery right before it (numbers, "lifetime" and "total" between
    /// them or not): a place or any other word before it makes it the
    /// site's, the load's or the home's.
    #[test]
    fn an_import_is_a_battery_s_own_only_right_after_its_word() {
        for t in [
            "Battery Import",
            "Battery Export",
            "Battery 1 Lifetime Import",
            "Powerwall battery import",
        ] {
            assert_eq!(counts(&[t], "kWh"), Counts::Stored, "{t}");
        }
        for t in [
            "Powerwall Site Import",
            "Powerwall Load Import",
            "Tesla Powerwall Site Import",
            "Powerwall 2 Site Import",
            "Powerwall Energy Import",
            "Powerwall Busway Import",
            "sonnenBatterie House Import",
            "BatteryBox Load Import",
            "Battery Box Site Import",
            "Speicher Haus Import",
            "Hausspeicher Last Import",
            "Battery inverter grid import",
        ] {
            assert_eq!(counts(&[t], "kWh"), Counts::Drawn, "{t}");
        }
        assert_eq!(counts(&["Powerwall Site Export"], "kWh"), Counts::Returned);
        assert_eq!(
            counts(&["battery_export", "Battery Export"], "kWh"),
            Counts::Stored
        );
    }

    /// "Speicher" names a battery only in the stores of electricity
    /// (Batteriespeicher, Stromspeicher, Hausspeicher, Heimspeicher,
    /// Solarspeicher, PV-Speicher, Akkuspeicher): a bare "Speicher" and
    /// every other store is none, and a discharge with no battery named is
    /// still stored.
    #[test]
    fn speicher_is_a_battery_only_as_a_store_of_electricity() {
        for t in [
            "Hausspeicher Ladung",
            "Batteriespeicher Entladung",
            "PV-Speicher Ladung",
            "PV Speicher Ladung",
            "Speicher Entladung",
        ] {
            assert_eq!(counts(&[t], "kWh"), Counts::Stored, "{t}");
        }
        for t in [
            "Speicher Ladung",
            "Schichtspeicher Ladung",
            "Kombispeicher Ladung",
            "WW-Speicher Ladung",
            "WP Speicherladung",
            "Pufferspeicher Ladung",
        ] {
            assert_eq!(counts(&[t], "kWh"), Counts::Drawn, "{t}");
        }
    }

    /// A word of a thing that draws (a pump, a fan, a lamp, a dehumidifier)
    /// makes a total no battery's flow, for a charge as for a discharge.
    #[test]
    fn a_thing_that_draws_is_never_a_battery_s_flow() {
        for t in [
            "Speicherladepumpe",
            "Speicherladepumpe Energie",
            "Speicher Ladepumpe",
            "Ladepumpe Speicher",
            "Akku Ladepumpe",
            "Hausspeicher Ladepumpe",
            "Dehumidifier discharge",
            "Discharge lamp energy",
            "Battery charge fan energy",
            "Akku Lüfter Ladung",
        ] {
            assert_eq!(counts(&[t], "kWh"), Counts::Drawn, "{t}");
        }
    }

    /// The charge stems lade, laad, ladd and lading count at a word's start
    /// or right after a battery's or a store's word inside one compound,
    /// never after other letters; and a loss is use, so a total of one
    /// stays drawn.
    #[test]
    fn the_charge_stems_count_at_a_word_s_start_and_a_loss_stays_drawn() {
        for t in [
            "Battery Blade energy",
            "Batterie Schublade",
            "Akku Ladeverlust",
            "Batterie Ladeverluste",
            "Battery charge losses",
        ] {
            assert_eq!(counts(&[t], "kWh"), Counts::Drawn, "{t}");
        }
        for t in [
            "Batterie Ladeenergie",
            "Accu laadenergie",
            "Akkuladung",
            "Akkuladeenergie",
            "Hausspeicherladung",
        ] {
            assert_eq!(counts(&[t], "kWh"), Counts::Stored, "{t}");
        }
    }

    /// A discharge with no battery named is stored only when its word
    /// stands alone or begins a compound with a word of energy, and no
    /// thing that draws stands beside it.
    #[test]
    fn a_discharge_with_no_battery_named_stands_alone() {
        for t in [
            "Discharged energy",
            "Total discharge",
            "LUNA2000 total discharge",
            "SmartShunt discharged energy",
            "Speicher Entladung",
            "Entladeenergie",
            "Entladung",
            "Gesamtentladung",
        ] {
            assert_eq!(counts(&[t], "kWh"), Counts::Stored, "{t}");
        }
        for t in [
            "Purkupuhallin energia",
            "Discharge lamp energy",
            "Dehumidifier discharge",
            "Lavatrice scarico",
        ] {
            assert_eq!(counts(&[t], "kWh"), Counts::Drawn, "{t}");
        }
    }

    /// A "VE" in capitals is no vehicle beside "Victron" or one of its
    /// words, nor in a name written all in capitals; and a robot vacuum's,
    /// a power tool's, a laptop's or a phone's battery is no home storage.
    #[test]
    fn victron_s_ve_capitals_and_appliances_batteries() {
        for t in ["Victron VE battery charge", "NABÍJENÍ BATERIE VE SKLEPĚ"] {
            assert_eq!(counts(&[t], "kWh"), Counts::Stored, "{t}");
        }
        for t in [
            "Charge batterie VE",
            "Batería VE carga",
            "Robot vacuum battery charge",
            "Saugroboter Akku Ladung",
            "Power tool battery charge",
            "Drill battery charging",
            "Akkuschrauber Ladung",
            "Werkzeug Akku Ladung",
            "Laptop battery charge",
            "Phone battery charge",
        ] {
            assert_eq!(counts(&[t], "kWh"), Counts::Drawn, "{t}");
        }
    }

    /// Beside V2H, V2G, V2L or V2X, energy into the grid or to it is energy
    /// out in the languages read, while a place with no direction stays
    /// drawn, as does energy from the grid.
    #[test]
    fn beside_v2h_energy_into_the_grid_is_out_in_the_languages_read() {
        for t in [
            "V2G Energie ins Netz",
            "V2G Energie in das Netz",
            "V2G Energie ans Netz",
            "V2G energie naar het net",
            "V2G énergie au réseau",
            "V2G energía a la red",
            "V2G energia alla rete",
            "V2G energia verkkoon",
            "V2G energi till nätet",
            "V2G energi til nettet",
            "V2G energia do sieci",
            "V2G energie do sítě",
            "V2G energy into the grid",
            "V2G energy to the grid",
        ] {
            assert_eq!(counts(&[t], "kWh"), Counts::Returned, "{t}");
        }
        for t in [
            "Grid V2G energy",
            "House V2H energy",
            "V2H Energie aus dem Netz",
            "V2G energie van het net",
            "V2G énergie du réseau",
            "V2G energía de la red",
            "V2G energia dalla rete",
        ] {
            assert_eq!(counts(&[t], "kWh"), Counts::Drawn, "{t}");
        }
    }

    /// After a battery's own word (battery, Batterie, Akku…), a word of
    /// energy and "DC" may also stand before its import or export; a brand's
    /// or a gateway's word still needs a battery's word right before it.
    #[test]
    fn energy_and_dc_may_stand_between_a_battery_s_word_and_its_import() {
        for t in [
            "Battery Energy Import",
            "Battery DC import",
            "Battery DC Energy Export",
            "Batterie Energie Import",
            "Akku Energie Export",
            "Powerwall battery energy import",
        ] {
            assert_eq!(counts(&[t], "kWh"), Counts::Stored, "{t}");
        }
        assert_eq!(
            counts(&["battery_energy_import", "Battery Energy Import"], "kWh"),
            Counts::Stored
        );
        for t in [
            "Powerwall Energy Import",
            "sonnenBatterie Energy Import",
            "BatteryBox Energy Import",
            "Battery AC import",
        ] {
            assert_eq!(counts(&[t], "kWh"), Counts::Drawn, "{t}");
        }
        assert_eq!(
            counts(
                &["sonnenbatterie_energy_import", "sonnenBatterie Energy Import"],
                "kWh"
            ),
            Counts::Drawn
        );
    }

    /// The charge stems also count right after a prefix of charging up (op,
    /// opp, up, upp, auf, re), and still never after other letters.
    #[test]
    fn the_charge_stems_count_after_a_prefix_of_charging_up() {
        for t in [
            "Batteri opplading",
            "Batteri uppladdad energi",
            "Akku Aufladeenergie",
            "Batterieaufladeenergie",
        ] {
            assert_eq!(counts(&[t], "kWh"), Counts::Stored, "{t}");
        }
        for t in ["Battery Blade energy", "Batterie Schublade"] {
            assert_eq!(counts(&[t], "kWh"), Counts::Drawn, "{t}");
        }
    }

    #[test]
    fn counts_of_a_period_start_again() {
        for t in [
            "Energy today",
            "total_daily_energy",
            "Energy yesterday",
            "Energy this month",
            "Monthly energy",
            "Energy last_reset",
            "Energie heute",
            "Tagesverbrauch",
            "Monatsverbrauch",
            "Wochenverbrauch",
            "Verbruik vandaag",
            "Maandverbruik",
            "Consommation journalière",
            "Consommation quotidienne",
            "Energía hoy",
            "Consumo diario",
            "Consumo diário",
            "Energia hoje",
            "Energia ontem",
            "Consumo giornaliero",
            "Zużycie dobowe",
            "Förbrukning idag",
            "Dagligt forbrug",
            "Energy week",
        ] {
            assert_eq!(counts(&[t], "kWh"), Counts::Period, "{t}");
        }
        // Energy that went out during a day is still energy out.
        assert_eq!(counts(&["Energy returned today"], "kWh"), Counts::Returned);
    }

    #[test]
    fn phases_are_named() {
        assert_eq!(phase(&["energy_l1"]), Some(0));
        assert_eq!(phase(&["Energy L2"]), Some(1));
        assert_eq!(phase(&["L3 power"]), Some(2));
        assert_eq!(phase(&["Phase A energy"]), Some(0));
        assert_eq!(phase(&["phase_b_power"]), Some(1));
        assert_eq!(phase(&["Phase 3 voltage"]), Some(2));
        assert_eq!(phase(&["phaseC"]), Some(2));
        assert_eq!(phase(&["Fase 2"]), Some(1));
        assert_eq!(phase(&["ph1_current"]), Some(0));
        assert_eq!(phase(&["Total energy"]), None);
        assert_eq!(phase(&["Three phase energy"]), None);
        assert_eq!(phase(&["Channel 1 energy"]), None);
        assert_eq!(phase(&["CT1 energy"]), None);
        assert_eq!(phase(&["Pump L"]), None);
    }

    /// Where each total stands, laid out afresh; laid out again with the
    /// meters it gives, each stays where it stands.
    fn of(names: &[&str]) -> Vec<Among> {
        let texts: Vec<[&str; 1]> = names.iter().map(|n| [*n]).collect();
        let refs: Vec<&[&str]> = texts.iter().map(|t| t.as_slice()).collect();
        let fresh = among(&refs);
        let meters: Vec<bool> = fresh.iter().map(|a| *a == Meter).collect();
        assert_eq!(among_after(&refs, &meters), fresh, "{names:?} again");
        fresh
    }

    /// Where each total stands when the first `was.len()` were laid out
    /// before, those of `was` that are true its meters then.
    fn after(names: &[&str], was: &[bool]) -> Vec<Among> {
        let texts: Vec<[&str; 1]> = names.iter().map(|n| [*n]).collect();
        let refs: Vec<&[&str]> = texts.iter().map(|t| t.as_slice()).collect();
        among_after(&refs, was)
    }

    use Among::{Meter, Same, Share};

    #[test]
    fn a_meter_stays_a_meter_when_totals_come_beside_it() {
        let phases = ["Energy L1", "Energy L2", "Energy L3"];
        let with_total = [&phases[..], &["Energy total"]].concat();
        // The phases were each counted: they stay so, and the total of the
        // whole that comes beside them is the same energy.
        assert_eq!(
            after(&with_total, &[true, true, true]),
            [Meter, Meter, Meter, Same]
        );
        // A phase that comes with it is counted with them.
        assert_eq!(after(&with_total, &[true, true]), [Meter, Meter, Meter, Same]);
        assert_eq!(after(&["Energy", "Total Energy"], &[true]), [Meter, Same]);
        assert_eq!(
            after(&["Afname dag", "Afname nacht", "Afname totaal"], &[true, true]),
            [Meter, Meter, Same]
        );
        // Another circuit that comes beside them is a meter of its own.
        assert_eq!(
            after(
                &[&with_total[..], &["Heat pump energy"]].concat(),
                &[true, true, true]
            ),
            [Meter, Meter, Meter, Same, Meter]
        );
        // Laid out before with its total, or never: as afresh.
        assert_eq!(
            after(&with_total, &[false, false, false, true]),
            [Share, Share, Share, Meter]
        );
        assert_eq!(after(&with_total, &[]), [Share, Share, Share, Meter]);
        // A total of the whole that comes beside a meter of another energy
        // is a meter of its own.
        assert_eq!(after(&["Dryer energy", "Total energy"], &[true]), [Meter, Meter]);
    }

    #[test]
    fn phases_beside_a_total_of_the_whole_are_its_shares() {
        let phases = ["Energy L1", "Energy L2", "Energy L3"];
        assert_eq!(of(&phases), [Meter, Meter, Meter]);
        assert_eq!(
            of(&[&phases[..], &["Total energy"]].concat()),
            [Share, Share, Share, Meter]
        );
        assert_eq!(
            of(&[&phases[..], &["Energy"]].concat()),
            [Share, Share, Share, Meter]
        );
        assert_eq!(
            of(&[
                "Phase A Energy",
                "Phase B Energy",
                "Phase C Energy",
                "Total Active Energy"
            ]),
            [Share, Share, Share, Meter]
        );
        assert_eq!(
            of(&["Mains L1", "Mains L2", "Mains L3", "Mains energy all phases"]),
            [Share, Share, Share, Meter]
        );
        // Another circuit is no total of the whole: each is counted.
        assert_eq!(
            of(&[&phases[..], &["Heat pump energy"]].concat()),
            [Meter, Meter, Meter, Meter]
        );
        assert_eq!(
            of(&[&phases[..], &["Heat pump total energy"]].concat()),
            [Meter, Meter, Meter, Meter]
        );
        assert_eq!(
            of(&[&phases[..], &["Total energy", "Heat pump energy"]].concat()),
            [Share, Share, Share, Meter, Meter]
        );
    }

    #[test]
    fn a_total_that_names_its_phases_is_the_whole() {
        let phases = ["Energy L1", "Energy L2", "Energy L3"];
        for whole in [
            "Energy L1-L3",
            "Energy L1+L2+L3",
            "Total energy L1-L3",
            "Summe L1-L3",
            "Energy L123",
            "Energy L1-3",
            "L1 L2 L3 energy",
        ] {
            assert_eq!(
                of(&[&phases[..], &[whole]].concat()),
                [Share, Share, Share, Meter],
                "{whole}"
            );
            assert_eq!(phase(&[whole]), None, "{whole}");
        }
        assert_eq!(
            of(&[
                "Phase A energy",
                "Phase B energy",
                "Phase C energy",
                "Phase A-C energy"
            ]),
            [Share, Share, Share, Meter]
        );
        assert_eq!(
            of(&[&phases[..], &["Energy phases A-C"]].concat()),
            [Share, Share, Share, Meter]
        );
        // A split-phase home's two legs and their sum.
        assert_eq!(
            of(&["Energy L1", "Energy L2", "Energy L1+L2"]),
            [Share, Share, Meter]
        );
        // A unit after a phase names no other phase.
        assert_eq!(phase(&["Current L2 A"]), Some(1));
        assert_eq!(phase(&["Phase 2 current", "phase_2_current"]), Some(1));
    }

    #[test]
    fn tariffs_beside_a_total_of_them_are_its_shares() {
        assert_eq!(of(&["Afname dag", "Afname nacht"]), [Meter, Meter]);
        assert_eq!(of(&["Day energy", "Night energy"]), [Meter, Meter]);
        assert_eq!(
            of(&["Afname dag", "Afname nacht", "Afname totaal"]),
            [Share, Share, Meter]
        );
        assert_eq!(
            of(&["Energy Delivered Tariff 1", "Energy Delivered Tariff 2"]),
            [Meter, Meter]
        );
        assert_eq!(
            of(&[
                "Energy Delivered Tariff 1",
                "Energy Delivered Tariff 2",
                "Energy Delivered Total"
            ]),
            [Share, Share, Meter]
        );
        assert_eq!(of(&["Energy T1", "Energy T2", "Energy"]), [Share, Share, Meter]);
        assert_eq!(
            of(&["Strom HT", "Strom NT", "Strom gesamt"]),
            [Share, Share, Meter]
        );
        assert_eq!(
            of(&["Normaal tarief", "Dal tarief", "Totaal verbruik"]),
            [Share, Share, Meter]
        );
        // An inverter's day counts beside its totals.
        assert_eq!(
            of(&[
                "Day Energy Bought",
                "Total Energy Bought",
                "Day Load Consumption",
                "Total Load Consumption"
            ]),
            [Share, Meter, Share, Meter]
        );
        // A day without its total is counted.
        assert_eq!(of(&["Energy day"]), [Meter]);
    }

    #[test]
    fn the_same_energy_twice_is_one_meter() {
        assert_eq!(of(&["Energy", "Total Energy"]), [Same, Meter]);
        assert_eq!(of(&["Total Energy", "Energy"]), [Meter, Same]);
        assert_eq!(of(&["Energy import", "Energy"]), [Meter, Same]);
        assert_eq!(of(&["Energy", "Energy bought from grid"]), [Same, Meter]);
        // Channels with words of their own are each a meter.
        assert_eq!(of(&["Kitchen energy", "Heat pump energy"]), [Meter, Meter]);
        assert_eq!(of(&["CT1 energy", "CT2 energy"]), [Meter, Meter]);
        assert_eq!(of(&["Energy 1", "Energy 2"]), [Meter, Meter]);
        assert_eq!(of(&["Left energy", "Right energy"]), [Meter, Meter]);
        assert_eq!(of(&["Energy", "Heat pump energy"]), [Meter, Meter]);
        assert_eq!(of(&["Pokój dzienny", "Kuchnia"]), [Meter, Meter]);
    }

    #[test]
    fn energy_out_is_returned_in_every_language_read() {
        for t in [
            "Wirkenergie Lieferung",
            "Energie Lieferung",
            "Netzlieferung",
            "Energie Abgabe",
            "Netzabgabe",
            "Überschuss",
            "Energia esportata",
            "Energía devuelta",
            "Energia devolvida",
            "Energia sprzedana",
            "Energia wysłana do sieci",
            "Dodávka do sítě",
            "Energi til nettet",
            "Energi till nätet",
            "Verkkoon syötetty",
            "Energy out",
            "Grid energy out",
            "Energy into grid",
            "Energie minus",
            "Energie A-",
            "Wirkenergie -A",
            "Summation received",
        ] {
            assert_eq!(counts(&[t], "kWh"), Counts::Returned, "{t}");
        }
        // Their energy in is drawn, and the meter of the two.
        for t in ["Wirkenergie Bezug", "Energie A+", "Summation delivered"] {
            assert_eq!(counts(&[t], "kWh"), Counts::Drawn, "{t}");
        }
    }

    #[test]
    fn names_of_things_that_draw_are_drawn() {
        // Air in Portuguese is no Swedish year; a charger of batteries no
        // battery's charge; a pump, a heater, a steam or heat generator, a
        // converter, an ice maker, a fan and a factory's hall draw.
        for t in [
            "Ar condicionado",
            "Energia ar condicionado",
            "Bomba de calor ar-água",
            "Purificador de ar",
            "Caricabatterie",
            "Solarpumpe",
            "Pool solar pump",
            "Solar water heater",
            "Calentador solar",
            "Zonneboiler",
            "Dampferzeuger",
            "Steam generator",
            "Générateur de vapeur",
            "Wärmeerzeuger",
            "Energía convertidor",
            "Výrobník ledu",
            "Reverse osmosis",
            "Return fan",
            "Produktionshalle",
        ] {
            assert_eq!(counts(&[t], "kWh"), Counts::Drawn, "{t}");
        }
        // A Swedish year after a word that makes it one is still a period.
        for t in ["Energi i år", "Förbrukning per år"] {
            assert_eq!(counts(&[t], "kWh"), Counts::Period, "{t}");
        }
        // A generator alone, the sun alone and a return alone are still out.
        for t in ["Generator energy", "Solar energy", "Return energy"] {
            assert_eq!(counts(&[t], "kWh"), Counts::Returned, "{t}");
        }
    }

    #[test]
    fn a_total_beside_its_phases_is_the_whole_in_every_language_read() {
        let phases = ["Energia L1", "Energia L2", "Energia L3"];
        for whole in [
            "Energia całkowita",
            "Całkowita energia czynna pobrana",
            "Energia complessiva",
            "Gesamtenergie",
            "Gesamtbezug",
            "Kokonaisenergia",
            "Energi i alt",
            "Energi summa",
            "Energi totalt",
        ] {
            assert_eq!(
                of(&[&phases[..], &[whole]].concat()),
                [Share, Share, Share, Meter],
                "{whole}"
            );
        }
        // Phases named in Swedish, Czech and Finnish.
        for (word, whole) in [
            ("fas", "Energi totalt"),
            ("fáze", "Energie celková"),
            ("vaihe", "Energia yhteensä"),
        ] {
            let names: Vec<String> = (1..=3).map(|n| format!("Energi {word} {n}")).collect();
            let mut all: Vec<&str> = names.iter().map(String::as_str).collect();
            all.push(whole);
            assert_eq!(of(&all), [Share, Share, Share, Meter], "{word}");
            assert_eq!(phase(&[&names[1]]), Some(1), "{word}");
        }
        // A word for a phase before L1 to L3: the Polish "faza", "Ph".
        for (word, whole) in [
            ("Energia faza", "Energia całkowita"),
            ("Energia faza", "Energia suma"),
            ("Energy Ph", "Total energy"),
            ("Energy phase", "Total energy"),
        ] {
            let names: Vec<String> = (1..=3).map(|n| format!("{word} L{n}")).collect();
            let mut all: Vec<&str> = names.iter().map(String::as_str).collect();
            all.push(whole);
            assert_eq!(of(&all), [Share, Share, Share, Meter], "{word}");
            assert_eq!(phase(&[&names[2]]), Some(2), "{word}");
        }
        // Phases named R, S, T, as in Italy and Spain.
        let names = [
            "Energia fase R",
            "Energia fase S",
            "Energia fase T",
            "Energia totale",
        ];
        assert_eq!(of(&names), [Share, Share, Share, Meter]);
        assert_eq!(
            names[..3].iter().map(|n| phase(&[n])).collect::<Vec<_>>(),
            [Some(0), Some(1), Some(2)]
        );
        assert_eq!(phase(&["Energia fase R-S-T"]), None);
        // A word run together that ends as R, S or T is no phase.
        assert_eq!(phase(&["Energi faser"]), None);
        assert_eq!(phase(&["Energia fases"]), None);
    }

    #[test]
    fn heat_and_gas_need_words_of_the_medium() {
        // The names of the merged branch's recheck, each with its answer:
        // electricity is the default, so a load is never lost.
        for t in [
            "Baseboard heat energy",
            "Floor heat energy",
            "Aux heat energy",
            "Heat strips energy",
            "Heat lamp energy",
            "Garage heat",
            "Electric heat energy",
            "Heat Energy Consumption",
            "Gas dryer energy",
            "Gas boiler",
            "Gas furnace energy",
            "Gaz chaudière énergie",
            "Thermal printer energy",
            // No phrase of the medium alone decides them.
            "Heat recovery energy",
            "Värme energi",
        ] {
            assert_eq!(counts(&[t], "kWh"), Counts::Drawn, "{t}");
        }
        for t in [
            "Heat energy",
            "Wärmemenge",
            "Fernwärme",
            "Heat Meter Energy",
            "Heat pump heat energy",
            "Heat Energy Production",
            "Gas energy",
            "Gasverbrauch",
        ] {
            assert_eq!(counts(&[t], "kWh"), Counts::HeatOrGas, "{t}");
        }
    }

    #[test]
    fn heat_and_gas_are_no_electricity() {
        for t in [
            "Heat quantity",
            "Heat output",
            "Heat produced",
            "Heat delivered",
            "Heat meters",
            "Thermal energy",
            "District heating",
            "Wärmeenergie",
            "Wärmezähler",
            "Wärmemengenzähler",
            "Heizwärme",
            "Värmemängd",
            "Fjärrvärme",
            "Warmtemeter",
            "Kaukolämpö",
            "Énergie thermique",
            "Quantité de chaleur",
            "Energía térmica",
            "Energia termica",
            "Energia cieplna",
            "Tepelná energie",
            "Heat pump heat produced",
            "Heat pump heat output",
            "Wärmepumpe Wärmemenge",
            "Gas consumption",
            "Gas usage",
            "Gas meter",
            "Gas total",
            "Natural gas",
            "Erdgas",
            "Gaszähler",
            "Gasverbruik",
            "Gasförbrukning",
            "Consommation de gaz",
            "Consumo gas",
            "Consumo de gas",
            "Zużycie gazu",
            "Spotřeba plynu",
        ] {
            assert_eq!(counts(&[t], "kWh"), Counts::HeatOrGas, "{t}");
        }
        // A heat pump draws electricity, in every language read, and heat
        // or gas alone is no phrase of the medium.
        for t in [
            "Heat pump energy",
            "Heat pump energy consumed",
            "Heat pump total energy",
            "Wärmepumpe",
            "Warmtepomp",
            "Pompe à chaleur",
            "Bomba de calor",
            "Pompa di calore",
            "Pompa ciepła",
            "Värmepump",
            "Lämpöpumppu",
            "Warmte",
            "Énergie chaleur",
            "Gaz",
            "Heat energy used",
            "Gas meter power",
            "Gas meter electricity",
            "Fernwärme Strom",
        ] {
            assert_eq!(counts(&[t], "kWh"), Counts::Drawn, "{t}");
        }
    }

    /// What is used of a heat meter's heat, of district heating's or of gas
    /// is heat or gas used, whatever it went to: a word of consumption or
    /// of an appliance beside them is no electricity.
    #[test]
    fn a_heat_meter_s_heat_and_gas_used_are_heat_and_gas() {
        for t in [
            "Gas meter consumption",
            "Gas energy consumption",
            "Gas energy used",
            "Gas meter usage",
            "Erdgas Verbrauch",
            "Gaszähler Verbrauch",
            "Gas Verbrauch",
            "Gas verbruik",
            "Gas förbrukning",
            "Kaasun kulutus",
            "Gasverbrauch Therme",
            "Gasverbrauch Kessel",
            "Boiler gas consumption",
            "Consommation gaz chaudière",
            "Consumo gas caldaia",
            "Consumo de gas caldera",
            "Gasverbruik ketel",
            "Fernwärme Verbrauch",
            "Kaukolämpö kulutus",
            "Warmtemeter verbruik",
            "Heat meter consumption",
            "District heating consumption",
            "Wärmemenge Fußbodenheizung",
            "Fußbodenheizung Wärmemenge",
        ] {
            assert_eq!(counts(&[t], "kWh"), Counts::HeatOrGas, "{t}");
        }
        // Gas and consumption beside an appliance with no phrase of gas
        // draw, as heat made beside a word of consumption does.
        for t in ["Gas dryer energy", "Gas boiler", "Heat Energy Consumption"] {
            assert_eq!(counts(&[t], "kWh"), Counts::Drawn, "{t}");
        }
    }

    /// Heat written in Dutch with a hyphen or as "thermische energie", and
    /// a Finnish heat pump's heat, whose words start as a lamp's.
    #[test]
    fn heat_in_dutch_and_finnish_is_heat() {
        for t in [
            "Warmte-energie",
            "Warmteenergie",
            "Thermische energie",
            "Lämpöpumppu lämpöenergia",
            "Lämpöpumpun lämpöenergia",
            "Lämpöpumppu lämpömäärä",
            "Ilmalämpöpumppu lämpöenergia",
        ] {
            assert_eq!(counts(&[t], "kWh"), Counts::HeatOrGas, "{t}");
        }
        assert_eq!(counts(&["Lämpöpumppu"], "kWh"), Counts::Drawn);
        assert_eq!(counts(&["Lamp heat energy"], "kWh"), Counts::Drawn);
    }

    /// An electric heater's heat, in the forms of the words that name one.
    #[test]
    fn electric_heaters_in_every_form_draw() {
        for t in [
            "Auxiliary heat energy",
            "Underfloor heat energy",
            "Emergency heat energy",
            "Backup heat energy",
            "Back up heat energy",
            "Infrared heat energy",
            "Immersion heat energy",
            "Sauna heat energy",
            "Zusatzheizung Wärmeenergie",
            "Heizstab Wärmeenergie",
        ] {
            assert_eq!(counts(&[t], "kWh"), Counts::Drawn, "{t}");
        }
    }

    #[test]
    fn heat_and_gas_in_mj_or_gj_whatever_their_words() {
        for (t, unit) in [
            ("Energy", "MJ"),
            ("Total energy", "GJ"),
            ("Baseboard heat energy", "MJ"),
            ("Heat pump energy", " gj "),
        ] {
            assert_eq!(counts(&[t], unit), Counts::HeatOrGas, "{t} in {unit}");
        }
        assert_eq!(counts(&["Energy"], "kWh"), Counts::Drawn);
        assert_eq!(counts(&["Energy"], ""), Counts::Drawn);
    }

    #[test]
    fn an_id_and_a_name_are_read_together() {
        // The id spells the name again: its words are the phrase's, not
        // beside it.
        assert_eq!(
            counts(&["gas_consumption", "Gas consumption"], "kWh"),
            Counts::HeatOrGas
        );
        assert_eq!(counts(&["energy", "Heat energy"], "kWh"), Counts::HeatOrGas);
        assert_eq!(
            counts(&["heat_energy_consumption", "Heat Energy Consumption"], "kWh"),
            Counts::Drawn
        );
        assert_eq!(counts(&["baseboard", "Heat energy"], "kWh"), Counts::Drawn);
    }

    #[test]
    fn received_and_out_are_read_as_meters_and_strips_write_them() {
        for t in [
            "Summation received",
            "Energy received",
            "Energy out",
            "Grid out",
            "Energy out to grid",
            "Grid energy out",
        ] {
            assert_eq!(counts(&[t], "kWh"), Counts::Returned, "{t}");
        }
        for t in [
            "Energy received from the grid",
            "Received from grid",
            "Energy received grid",
            "Out 1 energy",
            "Energy Out1",
            "Out2",
            "Socket out energy",
            "Relay out energy",
            "Relay 1 out energy",
            "Socket 1 out energy",
            "Plug 2 out",
            "Channel 1 out",
            "Ch1 out energy",
        ] {
            assert_eq!(counts(&[t], "kWh"), Counts::Drawn, "{t}");
        }
    }

    #[test]
    fn a_whole_of_another_device_s_totals() {
        let w = |a: &str, b: &str| whole_of(&[a], &[b]);
        assert!(w("Total Energy", "Energy"));
        assert!(w("Total energy", "Energy L1"));
        assert!(w("Gesamtenergie", "Energie"));
        assert!(w("Energy L1-L3", "Energy"));
        // No word of the whole: two meters.
        assert!(!w("Energy", "Energy"));
        // Words of its own: another energy.
        assert!(!w("Total Energy", "Kitchen energy"));
        assert!(!w("Total heat pump energy", "Energy"));
        // A share is no whole.
        assert!(!w("Energy L1", "Energy"));
        assert!(!w("Total energy tariff 1", "Energy"));
    }

    /// A store of electricity in a compound with a word of heat is a night
    /// storage heater, no battery: its charge is drawn.
    #[test]
    fn a_store_in_a_compound_with_heat_is_no_battery() {
        for t in [
            "Nachtstromspeicher Aufladung",
            "Nachtstromspeicher Ladung",
            "Nachtstromspeicher Ladeenergie",
            "Nachtstromspeicher Beladung",
            "Nachtstromspeicher geladen",
            "Nachtstromspeicherofen Ladung",
            "Nachtstromspeicherheizung Aufladung",
            "Stromspeicherheizung Ladung",
            "Stromspeicherofen Aufladung",
        ] {
            assert_eq!(counts(&[t], "kWh"), Counts::Drawn, "{t}");
        }
        for t in ["Hausspeicher Ladung", "Stromspeicher Ladung"] {
            assert_eq!(counts(&[t], "kWh"), Counts::Stored, "{t}");
        }
    }

    /// Beside V2H only a whole word of energy is one: a compound that
    /// starts as energy's is judged by its rest, out when it says energy
    /// out, else drawn.
    #[test]
    fn beside_v2h_an_energy_compound_is_judged_by_its_rest() {
        for t in [
            "V2H Energieexport",
            "V2H Energieabgabe",
            "V2G energiteruglevering",
            "V2H energy",
            "V2H Energía",
            "V2H Gesamtenergie",
        ] {
            assert_eq!(counts(&[t], "kWh"), Counts::Returned, "{t}");
        }
        for t in [
            "V2H Energieverbrauch",
            "V2H Energiebezug",
            "V2H Energieentnahme",
            "V2H Energieaufnahme",
            "V2H Energiezufuhr",
            "V2H Energieladung",
            "V2H Gesamtenergieverbrauch",
            "V2G energieverbruik",
            "V2G energieafname",
            "V2G energiförbrukning",
            "V2G energiforbruk",
            "V2G energiforbrug",
            "V2G energiankulutus",
        ] {
            assert_eq!(counts(&[t], "kWh"), Counts::Drawn, "{t}");
        }
    }

    /// A battery's own word is also one that ends as one (Thuisbatterij,
    /// Hembatteri), its plurals, akusto and a store of electricity, before
    /// a word of energy or DC and its import.
    #[test]
    fn more_battery_words_may_stand_before_energy_and_an_import() {
        for t in [
            "Batterij energie import",
            "Batterij DC import",
            "Thuisbatterij energie import",
            "Hembatteri energi import",
            "Hausspeicher Energie Import",
            "Batteries Energy Import",
            "Batterien Energie Import",
            "Akusto energia import",
        ] {
            assert_eq!(counts(&[t], "kWh"), Counts::Stored, "{t}");
        }
        assert_eq!(
            counts(
                &["sonnenbatterie_energy_import", "sonnenBatterie Energy Import"],
                "kWh"
            ),
            Counts::Drawn
        );
    }

    /// "Tap", a loss, also ends a word after a charge: the total is drawn.
    #[test]
    fn tap_after_a_charge_is_a_loss() {
        for t in ["Batteri ladetap", "Akku ladetap", "Batteri ladningstap"] {
            assert_eq!(counts(&[t], "kWh"), Counts::Drawn, "{t}");
        }
        assert_eq!(counts(&["Batteri lading"], "kWh"), Counts::Stored);
    }

    /// A returned total and a drawn one of a device are one part's when
    /// their words differ only by words of direction.
    #[test]
    fn totals_whose_words_differ_by_direction_pair() {
        for (drawn, returned) in [
            ("Energy Consumed", "Energy Produced"),
            ("Grid import", "Grid export"),
            ("Energie Bezug", "Energie Einspeisung"),
            ("Total energy", "Total energy returned"),
            ("Energy Consumed Tariff 1", "Energy Produced Tariff 1"),
            ("Energy", "Energy fed in"),
            ("Energy from grid", "Energy to grid"),
            ("Energie A+", "Energie A-"),
            ("Power Consumed", "Power Produced"),
            ("energy_import", "energy_export"),
            ("Total Energy", "Energy Returned"),
            ("Total Energy Bought", "Total Energy Sold"),
            ("Grid Consumption", "Grid Feed-in"),
            ("Energy", "Energy Feed-in"),
            ("Power", "Power feed-in"),
            ("Grid import", "Grid feed in"),
        ] {
            assert_eq!(counts(&[returned], "kWh"), Counts::Returned, "{returned}");
            assert_eq!(counts(&[drawn], "kWh"), Counts::Drawn, "{drawn}");
            assert!(pairs(&[drawn], &[returned]), "{drawn} / {returned}");
        }
        for (drawn, returned) in [
            ("Grid import", "Solar yield"),
            ("Energy Consumed Tariff 2", "Energy Produced Tariff 1"),
            ("Energy", "Kitchen export"),
            ("Total energy import", "Energy export"),
            ("Heat pump energy", "Energy returned"),
            ("Grid energy", "Solar energy"),
            ("Grid power", "PV power"),
            ("House energy", "Energy fed in"),
            // A source's words are no direction: two channels, not one
            // part's two ways.
            ("Energy", "Solar Energy"),
            ("Total Power", "Solar Power"),
            ("Energy", "Solar yield"),
            ("Energy", "PV"),
            ("Energy", "Generation"),
            ("Energy", "Energy produced"),
        ] {
            assert!(!pairs(&[drawn], &[returned]), "{drawn} / {returned}");
        }
    }

    /// The lists of sources and of energy used hold only words the lists
    /// of energy out and of words that tell no energy from another have.
    #[test]
    fn sources_and_uses_are_the_lists_own_words() {
        for s in SOURCE {
            assert!(
                RETURNED.iter().any(|l| l.contains(s)) || RETURNED_UNLESS_DRAWS.contains(s),
                "{s}"
            );
        }
        for s in SOURCE_WORDS {
            assert!(RETURNED_WORDS.contains(s), "{s}");
        }
        for u in USE {
            assert!(PLAIN.contains(u), "{u}");
        }
    }

    #[test]
    fn each_drawn_meter_pairs_once_with_the_first_that_can() {
        let drawn: [&[&str]; 2] = [&["Energy Consumed Tariff 1"], &["Energy Consumed Tariff 2"]];
        let returned: [&[&str]; 2] = [&["Energy Produced Tariff 2"], &["Energy Produced Tariff 1"]];
        assert_eq!(pair_up(&drawn, &returned), [Some(1), Some(0)]);
        // Two that could pair with one: the first in the device's order.
        let drawn: [&[&str]; 1] = [&["Energy"]];
        let returned: [&[&str]; 2] = [&["Energy exported"], &["Energy returned"]];
        assert_eq!(pair_up(&drawn, &returned), [Some(0), None]);
        // A grid pair and a solar total beside it.
        let drawn: [&[&str]; 1] = [&["Grid import"]];
        let returned: [&[&str]; 2] = [&["Grid export"], &["Solar yield"]];
        assert_eq!(pair_up(&drawn, &returned), [Some(0), None]);
    }

    #[test]
    fn a_battery_s_total_says_which_way_it_goes() {
        for t in [
            "Total Battery Charge",
            "Battery energy in",
            "Battery Import",
            "Hausspeicher Ladung",
            "Battery charge power",
        ] {
            assert_eq!(discharges(&[t], "kWh"), Some(false), "{t}");
        }
        for t in [
            "Total Battery Discharge",
            "Battery Export",
            "Discharged energy",
            "Entladeenergie",
            "Battery discharge power",
        ] {
            assert_eq!(discharges(&[t], "kWh"), Some(true), "{t}");
        }
        for t in ["Energy", "Battery power", "Grid export", "Car battery in energy"] {
            assert_eq!(discharges(&[t], "kWh"), None, "{t}");
        }
    }

    #[test]
    fn a_home_battery_is_named_and_a_vehicle_s_is_not() {
        for t in [
            "Battery power",
            "Hausspeicher Leistung",
            "Powerwall power",
            "Akku Leistung",
        ] {
            assert!(names_a_battery(&[t]), "{t}");
        }
        for t in ["Power", "EV battery power", "Car battery power", "Grid power"] {
            assert!(!names_a_battery(&[t]), "{t}");
        }
    }

    /// A count of a period is one whatever else its words say, so energy
    /// returned or a battery's charge counted for a day stays a reading.
    #[test]
    fn a_period_is_found_beside_any_other_word() {
        for t in [
            "Energy produced today",
            "Battery charge today",
            "Total Daily Energy",
            "Einspeisung heute",
        ] {
            assert!(period(&[t]), "{t}");
        }
        for t in [
            "Day energy",
            "Energy produced",
            "Total Battery Charge",
            "Afname dag",
        ] {
            assert!(!period(&[t]), "{t}");
        }
        // As `counts` reads it where nothing else is said.
        for t in ["Energy Today", "Consumo diário", "Energy", "Strom Tag"] {
            assert_eq!(period(&[t]), counts(&[t], "kWh") == Counts::Period, "{t}");
        }
    }

    /// Heat or gas by the words that made it so: a gas total's phrases
    /// and parts name gas, every other such total is heat, a total in MJ
    /// or GJ that names no gas among them.
    #[test]
    fn heat_or_gas_is_gas_by_the_words_of_gas() {
        for (t, unit) in [
            ("Gas energy", "kWh"),
            ("Gas consumption", "kWh"),
            ("Gas Consumed", "GJ"),
            ("Gasverbrauch", "kWh"),
            ("Gasverbrauch Therme", "kWh"),
            ("Erdgas", "kWh"),
            ("Consommation de gaz", "kWh"),
            ("Zużycie gazu", "MJ"),
            ("Spotřeba plynu", "kWh"),
            ("Kaasun kulutus", "kWh"),
        ] {
            assert_eq!(counts(&[t], unit), Counts::HeatOrGas, "{t}");
            assert!(names_gas(&[t]), "{t}");
        }
        assert!(names_gas(&["gas_consumption", "Gas consumption"]));
        for (t, unit) in [
            ("Heat energy", "kWh"),
            ("Heat Meter Energy", "kWh"),
            ("Wärmemenge", "kWh"),
            ("Fernwärme", "kWh"),
            ("Heat pump heat energy", "kWh"),
            ("Kaukolämpö", "kWh"),
            ("Thermal Delivered", "GJ"),
            ("Energy", "MJ"),
            ("Gas", "MJ"),
        ] {
            assert_eq!(counts(&[t], unit), Counts::HeatOrGas, "{t}");
            assert!(!names_gas(&[t]), "{t}");
        }
    }

    #[test]
    fn a_measurement_names_its_meter() {
        use super::Meter::*;
        for (t, want) in [
            ("Gas flow", vec![Gas]),
            ("Gasdurchfluss", vec![Gas]),
            ("Débit gaz", vec![Gas]),
            ("Erdgas Durchfluss", vec![Gas]),
            ("Water flow", vec![Water]),
            ("Wassertemperatur", vec![Water]),
            ("Warmwasser Temperatur", vec![Water]),
            ("Température de l'eau", vec![Water]),
            ("Watertemperatuur", vec![Water]),
            ("Vattentemperatur", vec![Water]),
            ("Vandtemperatur", vec![Water]),
            ("Vedenlämpötila", vec![Water]),
            ("Temperatura ciepłej wody", vec![Water]),
            ("Teplota vody", vec![Water]),
            ("Heating flow", vec![Heat]),
            ("Heizkreis Volumen", vec![Heat]),
            ("Fernwärme Durchfluss", vec![Heat]),
            ("Heat meter volume", vec![Heat]),
            ("Kaukolämpö virtaus", vec![Heat]),
            ("Heizungswasser", vec![Water, Heat]),
            ("Flow", vec![]),
            ("Volume", vec![]),
            ("Temperature", vec![]),
            ("Lämpötila", vec![]),
            ("Teplota", vec![]),
        ] {
            assert_eq!(meters_named(&[t]), want, "{t}");
        }
    }

    #[test]
    fn a_heat_meter_s_power_by_its_words() {
        for t in [
            "Heat power",
            "Heat Power",
            "HeatPower",
            "Thermal power",
            "Heat pump heat power",
            "Wärmeleistung",
            "Heizleistung",
            "Thermische Leistung",
            "Warmtevermogen",
            "Puissance thermique",
            "Potencia térmica",
            "Potência térmica",
            "Potenza termica",
            "Moc cieplna",
            "Värmeeffekt",
            "Lämpöteho",
            "Tepelný výkon",
            "Heat meter power",
            "Wärmezähler Leistung",
            "Fernwärme Leistung",
        ] {
            assert!(heat_power(&[t]), "{t}");
        }
        for t in [
            "Power",
            "Heat pump power",
            "Wärmepumpe Leistung",
            "Heater power",
            "Gas meter power",
            "Power consumption",
        ] {
            assert!(!heat_power(&[t]), "{t}");
        }
    }

    #[test]
    fn a_temperature_names_its_side_of_the_circuit() {
        for t in [
            "Supply temperature",
            "Flow temperature",
            "FlowTemp",
            "Forward temperature",
            "Vorlauftemperatur",
            "Heizungsvorlauf",
            "Aanvoertemperatuur",
            "Température départ",
            "Temperatura de ida",
            "Temperatura impulsión",
            "Temperatura di mandata",
            "Temperatura zasilania",
            "Framledningstemperatur",
            "Fremløbstemperatur",
            "Turtemperatur",
            "Menoveden lämpötila",
            "Teplota přívodu",
        ] {
            assert_eq!(side(&[t]), Some(Side::Supply), "{t}");
        }
        for t in [
            "Return temperature",
            "Rücklauftemperatur",
            "Heizungsrücklauf",
            "Retourtemperatuur",
            "Température retour",
            "Temperatura de retorno",
            "Temperatura di ritorno",
            "Temperatura powrotu",
            "Returtemperatur",
            "Paluuveden lämpötila",
            "Teplota zpátečky",
        ] {
            assert_eq!(side(&[t]), Some(Side::Return), "{t}");
        }
        for t in [
            "Temperature",
            "Supply/return difference",
            "Water temperature",
            "Flow",
        ] {
            assert_eq!(side(&[t]), None, "{t}");
        }
    }

    #[test]
    fn units_of_totals_and_flows() {
        let near = |a: Option<f64>, b: f64| a.is_some_and(|a| (a - b).abs() < 1e-9 * b);
        for (u, wh) in [
            ("Wh", 1.0),
            ("kWh", 1000.0),
            ("MWh", 1e6),
            ("MJ", 277.777_777_777_8),
            (" GJ ", 277_777.777_777_8),
        ] {
            assert!(near(watt_hours(u), wh), "{u}");
        }
        for (u, l) in [
            ("L", 1.0),
            ("m³", 1000.0),
            ("m3", 1000.0),
            ("ft³", 28.316_846_592),
            ("CCF", 2_831.684_659_2),
            ("gal", 3.785_411_784),
        ] {
            assert!(near(litres(u), l), "{u}");
        }
        for (u, l) in [
            ("m³/h", 1000.0 / 60.0),
            ("L/h", 1.0 / 60.0),
            ("L/min", 1.0),
            ("ft³/min", 28.316_846_592),
            ("gal/min", 3.785_411_784),
        ] {
            assert!(near(litres_a_minute(u), l), "{u}");
        }
        // A milliwatt-hour is no megawatt-hour, and what is not listed is
        // none.
        for u in ["mWh", "kcal", "MCF", "mL", "fl. oz."] {
            assert_eq!(watt_hours(u).or(litres(u)), None, "{u}");
        }
        assert_eq!(litres_a_minute("m³/s"), None);
    }

    /// A power named with heat and a word of electricity or of its use
    /// beside the heat power is the electricity drawn for the heat (a heat
    /// pump's), no heat power.
    #[test]
    fn heat_power_beside_a_word_of_electricity_or_use_is_none() {
        for t in [
            "Heat Power Consumption",
            "Heat_Power_Consumption",
            "Heating power input",
            "Electric heating power",
            "Heat power used",
            "Thermische Leistung Verbrauch",
            "Heizleistung Aufnahme",
            "Heizleistungsaufnahme",
            "District heating electric power",
            "Fernwärme Strom Leistung",
        ] {
            assert!(!heat_power(&[t]), "{t}");
        }
        // What is used of a heat meter's or district heating's heat is
        // heat, as `counts` reads it: only a word of electricity beside
        // them makes it electricity.
        for t in [
            "Heat_Power_Production",
            "Heat power",
            "Heat meter power",
            "Wärmeleistung",
            "Heat meter power consumption",
            "District heating power consumption",
            "Fernwärme Leistung Verbrauch",
        ] {
            assert!(heat_power(&[t]), "{t}");
        }
    }

    #[test]
    fn a_net_register_is_the_energy_of_a_pair_with_its_words() {
        for (net, drawn, returned) in [
            ("Net energy", "Energy import", "Energy exported"),
            ("Energy export", "Energy import", "Energy returned"),
            ("Energy", "Energy import", "Energy export"),
            ("Grid net", "Grid import", "Grid export"),
            ("Energie Saldo", "Energie Bezug", "Energie Einspeisung"),
        ] {
            assert!(net_of(&[net], &[drawn], &[returned]), "{net}");
        }
        for (net, drawn, returned) in [
            ("Solar energy", "Energy import", "Energy export"),
            ("Heat pump net", "Grid import", "Grid export"),
            // No pair: no energy of a pair.
            ("Net energy", "Grid import", "Solar yield"),
        ] {
            assert!(!net_of(&[net], &[drawn], &[returned]), "{net}");
        }
    }

    #[test]
    fn a_power_and_a_total_share_their_words() {
        assert!(shares_words(&["PV1 Power"], &["Total PV Generation"]));
        assert!(shares_words(&["Grid power returned"], &["Total Grid Sell"]));
        assert!(!shares_words(&["PV1 Power"], &["Total Grid Sell"]));
        assert!(!shares_words(&["Power"], &["Total energy"]));
    }
}
