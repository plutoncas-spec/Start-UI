//! IANA timezone list and process-wide TZ helpers.
//!
//! The IDs mirror the sorted column 3 of the H700 `/usr/share/zoneinfo/zone.tab`
//! used by NextUI. A short city label and an integer fallback offset are kept
//! alongside each ID so the CLOCK screen can print `UTC-5 Bogota` even when
//! libc cannot resolve a zone at runtime.

use std::path::Path;
use std::sync::Mutex;

use crate::settings::{posix_tz, TZ_MAX, TZ_MIN};

extern "C" {
    fn tzset();
}

static TZ_LOCK: Mutex<()> = Mutex::new(());

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Timezone {
    /// IANA identifier, exactly as NextUI reads it from `zone.tab`.
    pub id: &'static str,
    /// Human-readable city used in the CLOCK row.
    pub city: &'static str,
    /// Winter/fallback offset, in hours east of UTC.
    pub offset: i8,
}

pub const TIMEZONES: &[Timezone] = &[
    Timezone {
        id: "Africa/Abidjan",
        city: "Abidjan",
        offset: 0,
    },
    Timezone {
        id: "Africa/Accra",
        city: "Accra",
        offset: 0,
    },
    Timezone {
        id: "Africa/Addis_Ababa",
        city: "Addis Ababa",
        offset: 3,
    },
    Timezone {
        id: "Africa/Algiers",
        city: "Algiers",
        offset: 1,
    },
    Timezone {
        id: "Africa/Asmara",
        city: "Asmara",
        offset: 3,
    },
    Timezone {
        id: "Africa/Bamako",
        city: "Bamako",
        offset: 0,
    },
    Timezone {
        id: "Africa/Bangui",
        city: "Bangui",
        offset: 1,
    },
    Timezone {
        id: "Africa/Banjul",
        city: "Banjul",
        offset: 0,
    },
    Timezone {
        id: "Africa/Bissau",
        city: "Bissau",
        offset: 0,
    },
    Timezone {
        id: "Africa/Blantyre",
        city: "Blantyre",
        offset: 2,
    },
    Timezone {
        id: "Africa/Brazzaville",
        city: "Brazzaville",
        offset: 1,
    },
    Timezone {
        id: "Africa/Bujumbura",
        city: "Bujumbura",
        offset: 2,
    },
    Timezone {
        id: "Africa/Cairo",
        city: "Cairo",
        offset: 2,
    },
    Timezone {
        id: "Africa/Casablanca",
        city: "Casablanca",
        offset: 1,
    },
    Timezone {
        id: "Africa/Ceuta",
        city: "Ceuta",
        offset: 1,
    },
    Timezone {
        id: "Africa/Conakry",
        city: "Conakry",
        offset: 0,
    },
    Timezone {
        id: "Africa/Dakar",
        city: "Dakar",
        offset: 0,
    },
    Timezone {
        id: "Africa/Dar_es_Salaam",
        city: "Dar es Salaam",
        offset: 3,
    },
    Timezone {
        id: "Africa/Djibouti",
        city: "Djibouti",
        offset: 3,
    },
    Timezone {
        id: "Africa/Douala",
        city: "Douala",
        offset: 1,
    },
    Timezone {
        id: "Africa/El_Aaiun",
        city: "El Aaiun",
        offset: 1,
    },
    Timezone {
        id: "Africa/Freetown",
        city: "Freetown",
        offset: 0,
    },
    Timezone {
        id: "Africa/Gaborone",
        city: "Gaborone",
        offset: 2,
    },
    Timezone {
        id: "Africa/Harare",
        city: "Harare",
        offset: 2,
    },
    Timezone {
        id: "Africa/Johannesburg",
        city: "Johannesburg",
        offset: 2,
    },
    Timezone {
        id: "Africa/Juba",
        city: "Juba",
        offset: 2,
    },
    Timezone {
        id: "Africa/Kampala",
        city: "Kampala",
        offset: 3,
    },
    Timezone {
        id: "Africa/Khartoum",
        city: "Khartoum",
        offset: 2,
    },
    Timezone {
        id: "Africa/Kigali",
        city: "Kigali",
        offset: 2,
    },
    Timezone {
        id: "Africa/Kinshasa",
        city: "Kinshasa",
        offset: 1,
    },
    Timezone {
        id: "Africa/Lagos",
        city: "Lagos",
        offset: 1,
    },
    Timezone {
        id: "Africa/Libreville",
        city: "Libreville",
        offset: 1,
    },
    Timezone {
        id: "Africa/Lome",
        city: "Lome",
        offset: 0,
    },
    Timezone {
        id: "Africa/Luanda",
        city: "Luanda",
        offset: 1,
    },
    Timezone {
        id: "Africa/Lubumbashi",
        city: "Lubumbashi",
        offset: 2,
    },
    Timezone {
        id: "Africa/Lusaka",
        city: "Lusaka",
        offset: 2,
    },
    Timezone {
        id: "Africa/Malabo",
        city: "Malabo",
        offset: 1,
    },
    Timezone {
        id: "Africa/Maputo",
        city: "Maputo",
        offset: 2,
    },
    Timezone {
        id: "Africa/Maseru",
        city: "Maseru",
        offset: 2,
    },
    Timezone {
        id: "Africa/Mbabane",
        city: "Mbabane",
        offset: 2,
    },
    Timezone {
        id: "Africa/Mogadishu",
        city: "Mogadishu",
        offset: 3,
    },
    Timezone {
        id: "Africa/Monrovia",
        city: "Monrovia",
        offset: 0,
    },
    Timezone {
        id: "Africa/Nairobi",
        city: "Nairobi",
        offset: 3,
    },
    Timezone {
        id: "Africa/Ndjamena",
        city: "Ndjamena",
        offset: 1,
    },
    Timezone {
        id: "Africa/Niamey",
        city: "Niamey",
        offset: 1,
    },
    Timezone {
        id: "Africa/Nouakchott",
        city: "Nouakchott",
        offset: 0,
    },
    Timezone {
        id: "Africa/Ouagadougou",
        city: "Ouagadougou",
        offset: 0,
    },
    Timezone {
        id: "Africa/Porto-Novo",
        city: "Porto-Novo",
        offset: 1,
    },
    Timezone {
        id: "Africa/Sao_Tome",
        city: "Sao Tome",
        offset: 0,
    },
    Timezone {
        id: "Africa/Tripoli",
        city: "Tripoli",
        offset: 2,
    },
    Timezone {
        id: "Africa/Tunis",
        city: "Tunis",
        offset: 1,
    },
    Timezone {
        id: "Africa/Windhoek",
        city: "Windhoek",
        offset: 2,
    },
    Timezone {
        id: "America/Adak",
        city: "Adak",
        offset: -10,
    },
    Timezone {
        id: "America/Anchorage",
        city: "Anchorage",
        offset: -9,
    },
    Timezone {
        id: "America/Anguilla",
        city: "Anguilla",
        offset: -4,
    },
    Timezone {
        id: "America/Antigua",
        city: "Antigua",
        offset: -4,
    },
    Timezone {
        id: "America/Araguaina",
        city: "Araguaina",
        offset: -3,
    },
    Timezone {
        id: "America/Argentina/Buenos_Aires",
        city: "Buenos Aires",
        offset: -3,
    },
    Timezone {
        id: "America/Argentina/Catamarca",
        city: "Catamarca",
        offset: -3,
    },
    Timezone {
        id: "America/Argentina/Cordoba",
        city: "Cordoba",
        offset: -3,
    },
    Timezone {
        id: "America/Argentina/Jujuy",
        city: "Jujuy",
        offset: -3,
    },
    Timezone {
        id: "America/Argentina/La_Rioja",
        city: "La Rioja",
        offset: -3,
    },
    Timezone {
        id: "America/Argentina/Mendoza",
        city: "Mendoza",
        offset: -3,
    },
    Timezone {
        id: "America/Argentina/Rio_Gallegos",
        city: "Rio Gallegos",
        offset: -3,
    },
    Timezone {
        id: "America/Argentina/Salta",
        city: "Salta",
        offset: -3,
    },
    Timezone {
        id: "America/Argentina/San_Juan",
        city: "San Juan",
        offset: -3,
    },
    Timezone {
        id: "America/Argentina/San_Luis",
        city: "San Luis",
        offset: -3,
    },
    Timezone {
        id: "America/Argentina/Tucuman",
        city: "Tucuman",
        offset: -3,
    },
    Timezone {
        id: "America/Argentina/Ushuaia",
        city: "Ushuaia",
        offset: -3,
    },
    Timezone {
        id: "America/Aruba",
        city: "Aruba",
        offset: -4,
    },
    Timezone {
        id: "America/Asuncion",
        city: "Asuncion",
        offset: -3,
    },
    Timezone {
        id: "America/Atikokan",
        city: "Atikokan",
        offset: -5,
    },
    Timezone {
        id: "America/Bahia",
        city: "Bahia",
        offset: -3,
    },
    Timezone {
        id: "America/Bahia_Banderas",
        city: "Bahia Banderas",
        offset: -6,
    },
    Timezone {
        id: "America/Barbados",
        city: "Barbados",
        offset: -4,
    },
    Timezone {
        id: "America/Belem",
        city: "Belem",
        offset: -3,
    },
    Timezone {
        id: "America/Belize",
        city: "Belize",
        offset: -6,
    },
    Timezone {
        id: "America/Blanc-Sablon",
        city: "Blanc-Sablon",
        offset: -4,
    },
    Timezone {
        id: "America/Boa_Vista",
        city: "Boa Vista",
        offset: -4,
    },
    Timezone {
        id: "America/Bogota",
        city: "Bogota",
        offset: -5,
    },
    Timezone {
        id: "America/Boise",
        city: "Boise",
        offset: -7,
    },
    Timezone {
        id: "America/Cambridge_Bay",
        city: "Cambridge Bay",
        offset: -7,
    },
    Timezone {
        id: "America/Campo_Grande",
        city: "Campo Grande",
        offset: -4,
    },
    Timezone {
        id: "America/Cancun",
        city: "Cancun",
        offset: -5,
    },
    Timezone {
        id: "America/Caracas",
        city: "Caracas",
        offset: -4,
    },
    Timezone {
        id: "America/Cayenne",
        city: "Cayenne",
        offset: -3,
    },
    Timezone {
        id: "America/Cayman",
        city: "Cayman",
        offset: -5,
    },
    Timezone {
        id: "America/Chicago",
        city: "Chicago",
        offset: -6,
    },
    Timezone {
        id: "America/Chihuahua",
        city: "Chihuahua",
        offset: -6,
    },
    Timezone {
        id: "America/Costa_Rica",
        city: "Costa Rica",
        offset: -6,
    },
    Timezone {
        id: "America/Creston",
        city: "Creston",
        offset: -7,
    },
    Timezone {
        id: "America/Cuiaba",
        city: "Cuiaba",
        offset: -4,
    },
    Timezone {
        id: "America/Curacao",
        city: "Curacao",
        offset: -4,
    },
    Timezone {
        id: "America/Danmarkshavn",
        city: "Danmarkshavn",
        offset: 0,
    },
    Timezone {
        id: "America/Dawson",
        city: "Dawson",
        offset: -7,
    },
    Timezone {
        id: "America/Dawson_Creek",
        city: "Dawson Creek",
        offset: -7,
    },
    Timezone {
        id: "America/Denver",
        city: "Denver",
        offset: -7,
    },
    Timezone {
        id: "America/Detroit",
        city: "Detroit",
        offset: -5,
    },
    Timezone {
        id: "America/Dominica",
        city: "Dominica",
        offset: -4,
    },
    Timezone {
        id: "America/Edmonton",
        city: "Edmonton",
        offset: -7,
    },
    Timezone {
        id: "America/Eirunepe",
        city: "Eirunepe",
        offset: -5,
    },
    Timezone {
        id: "America/El_Salvador",
        city: "El Salvador",
        offset: -6,
    },
    Timezone {
        id: "America/Fort_Nelson",
        city: "Fort Nelson",
        offset: -7,
    },
    Timezone {
        id: "America/Fortaleza",
        city: "Fortaleza",
        offset: -3,
    },
    Timezone {
        id: "America/Glace_Bay",
        city: "Glace Bay",
        offset: -4,
    },
    Timezone {
        id: "America/Goose_Bay",
        city: "Goose Bay",
        offset: -4,
    },
    Timezone {
        id: "America/Grand_Turk",
        city: "Grand Turk",
        offset: -5,
    },
    Timezone {
        id: "America/Grenada",
        city: "Grenada",
        offset: -4,
    },
    Timezone {
        id: "America/Guadeloupe",
        city: "Guadeloupe",
        offset: -4,
    },
    Timezone {
        id: "America/Guatemala",
        city: "Guatemala",
        offset: -6,
    },
    Timezone {
        id: "America/Guayaquil",
        city: "Guayaquil",
        offset: -5,
    },
    Timezone {
        id: "America/Guyana",
        city: "Guyana",
        offset: -4,
    },
    Timezone {
        id: "America/Halifax",
        city: "Halifax",
        offset: -4,
    },
    Timezone {
        id: "America/Havana",
        city: "Havana",
        offset: -5,
    },
    Timezone {
        id: "America/Hermosillo",
        city: "Hermosillo",
        offset: -7,
    },
    Timezone {
        id: "America/Indiana/Indianapolis",
        city: "Indianapolis",
        offset: -5,
    },
    Timezone {
        id: "America/Indiana/Knox",
        city: "Knox",
        offset: -6,
    },
    Timezone {
        id: "America/Indiana/Marengo",
        city: "Marengo",
        offset: -5,
    },
    Timezone {
        id: "America/Indiana/Petersburg",
        city: "Petersburg",
        offset: -5,
    },
    Timezone {
        id: "America/Indiana/Tell_City",
        city: "Tell City",
        offset: -6,
    },
    Timezone {
        id: "America/Indiana/Vevay",
        city: "Vevay",
        offset: -5,
    },
    Timezone {
        id: "America/Indiana/Vincennes",
        city: "Vincennes",
        offset: -5,
    },
    Timezone {
        id: "America/Indiana/Winamac",
        city: "Winamac",
        offset: -5,
    },
    Timezone {
        id: "America/Inuvik",
        city: "Inuvik",
        offset: -7,
    },
    Timezone {
        id: "America/Iqaluit",
        city: "Iqaluit",
        offset: -5,
    },
    Timezone {
        id: "America/Jamaica",
        city: "Jamaica",
        offset: -5,
    },
    Timezone {
        id: "America/Juneau",
        city: "Juneau",
        offset: -9,
    },
    Timezone {
        id: "America/Kentucky/Louisville",
        city: "Louisville",
        offset: -5,
    },
    Timezone {
        id: "America/Kentucky/Monticello",
        city: "Monticello",
        offset: -5,
    },
    Timezone {
        id: "America/Kralendijk",
        city: "Kralendijk",
        offset: -4,
    },
    Timezone {
        id: "America/La_Paz",
        city: "La Paz",
        offset: -4,
    },
    Timezone {
        id: "America/Lima",
        city: "Lima",
        offset: -5,
    },
    Timezone {
        id: "America/Los_Angeles",
        city: "Los Angeles",
        offset: -8,
    },
    Timezone {
        id: "America/Lower_Princes",
        city: "Lower Princes",
        offset: -4,
    },
    Timezone {
        id: "America/Maceio",
        city: "Maceio",
        offset: -3,
    },
    Timezone {
        id: "America/Managua",
        city: "Managua",
        offset: -6,
    },
    Timezone {
        id: "America/Manaus",
        city: "Manaus",
        offset: -4,
    },
    Timezone {
        id: "America/Marigot",
        city: "Marigot",
        offset: -4,
    },
    Timezone {
        id: "America/Martinique",
        city: "Martinique",
        offset: -4,
    },
    Timezone {
        id: "America/Matamoros",
        city: "Matamoros",
        offset: -6,
    },
    Timezone {
        id: "America/Mazatlan",
        city: "Mazatlan",
        offset: -7,
    },
    Timezone {
        id: "America/Menominee",
        city: "Menominee",
        offset: -6,
    },
    Timezone {
        id: "America/Merida",
        city: "Merida",
        offset: -6,
    },
    Timezone {
        id: "America/Metlakatla",
        city: "Metlakatla",
        offset: -9,
    },
    Timezone {
        id: "America/Mexico_City",
        city: "Mexico City",
        offset: -6,
    },
    Timezone {
        id: "America/Miquelon",
        city: "Miquelon",
        offset: -3,
    },
    Timezone {
        id: "America/Moncton",
        city: "Moncton",
        offset: -4,
    },
    Timezone {
        id: "America/Monterrey",
        city: "Monterrey",
        offset: -6,
    },
    Timezone {
        id: "America/Montevideo",
        city: "Montevideo",
        offset: -3,
    },
    Timezone {
        id: "America/Montserrat",
        city: "Montserrat",
        offset: -4,
    },
    Timezone {
        id: "America/Nassau",
        city: "Nassau",
        offset: -5,
    },
    Timezone {
        id: "America/New_York",
        city: "New York",
        offset: -5,
    },
    Timezone {
        id: "America/Nipigon",
        city: "Nipigon",
        offset: -5,
    },
    Timezone {
        id: "America/Nome",
        city: "Nome",
        offset: -9,
    },
    Timezone {
        id: "America/Noronha",
        city: "Noronha",
        offset: -2,
    },
    Timezone {
        id: "America/North_Dakota/Beulah",
        city: "Beulah",
        offset: -6,
    },
    Timezone {
        id: "America/North_Dakota/Center",
        city: "Center",
        offset: -6,
    },
    Timezone {
        id: "America/North_Dakota/New_Salem",
        city: "New Salem",
        offset: -6,
    },
    Timezone {
        id: "America/Nuuk",
        city: "Nuuk",
        offset: -2,
    },
    Timezone {
        id: "America/Ojinaga",
        city: "Ojinaga",
        offset: -6,
    },
    Timezone {
        id: "America/Panama",
        city: "Panama",
        offset: -5,
    },
    Timezone {
        id: "America/Pangnirtung",
        city: "Pangnirtung",
        offset: -5,
    },
    Timezone {
        id: "America/Paramaribo",
        city: "Paramaribo",
        offset: -3,
    },
    Timezone {
        id: "America/Phoenix",
        city: "Phoenix",
        offset: -7,
    },
    Timezone {
        id: "America/Port-au-Prince",
        city: "Port-au-Prince",
        offset: -5,
    },
    Timezone {
        id: "America/Port_of_Spain",
        city: "Port of Spain",
        offset: -4,
    },
    Timezone {
        id: "America/Porto_Velho",
        city: "Porto Velho",
        offset: -4,
    },
    Timezone {
        id: "America/Puerto_Rico",
        city: "Puerto Rico",
        offset: -4,
    },
    Timezone {
        id: "America/Punta_Arenas",
        city: "Punta Arenas",
        offset: -3,
    },
    Timezone {
        id: "America/Rainy_River",
        city: "Rainy River",
        offset: -6,
    },
    Timezone {
        id: "America/Rankin_Inlet",
        city: "Rankin Inlet",
        offset: -6,
    },
    Timezone {
        id: "America/Recife",
        city: "Recife",
        offset: -3,
    },
    Timezone {
        id: "America/Regina",
        city: "Regina",
        offset: -6,
    },
    Timezone {
        id: "America/Resolute",
        city: "Resolute",
        offset: -6,
    },
    Timezone {
        id: "America/Rio_Branco",
        city: "Rio Branco",
        offset: -5,
    },
    Timezone {
        id: "America/Santarem",
        city: "Santarem",
        offset: -3,
    },
    Timezone {
        id: "America/Santiago",
        city: "Santiago",
        offset: -3,
    },
    Timezone {
        id: "America/Santo_Domingo",
        city: "Santo Domingo",
        offset: -4,
    },
    Timezone {
        id: "America/Sao_Paulo",
        city: "Sao Paulo",
        offset: -3,
    },
    Timezone {
        id: "America/Scoresbysund",
        city: "Scoresbysund",
        offset: -2,
    },
    Timezone {
        id: "America/Sitka",
        city: "Sitka",
        offset: -9,
    },
    Timezone {
        id: "America/St_Barthelemy",
        city: "St Barthelemy",
        offset: -4,
    },
    Timezone {
        id: "America/St_Johns",
        city: "St Johns",
        offset: -4,
    },
    Timezone {
        id: "America/St_Kitts",
        city: "St Kitts",
        offset: -4,
    },
    Timezone {
        id: "America/St_Lucia",
        city: "St Lucia",
        offset: -4,
    },
    Timezone {
        id: "America/St_Thomas",
        city: "St Thomas",
        offset: -4,
    },
    Timezone {
        id: "America/St_Vincent",
        city: "St Vincent",
        offset: -4,
    },
    Timezone {
        id: "America/Swift_Current",
        city: "Swift Current",
        offset: -6,
    },
    Timezone {
        id: "America/Tegucigalpa",
        city: "Tegucigalpa",
        offset: -6,
    },
    Timezone {
        id: "America/Thule",
        city: "Thule",
        offset: -4,
    },
    Timezone {
        id: "America/Thunder_Bay",
        city: "Thunder Bay",
        offset: -5,
    },
    Timezone {
        id: "America/Tijuana",
        city: "Tijuana",
        offset: -8,
    },
    Timezone {
        id: "America/Toronto",
        city: "Toronto",
        offset: -5,
    },
    Timezone {
        id: "America/Tortola",
        city: "Tortola",
        offset: -4,
    },
    Timezone {
        id: "America/Vancouver",
        city: "Vancouver",
        offset: -8,
    },
    Timezone {
        id: "America/Whitehorse",
        city: "Whitehorse",
        offset: -7,
    },
    Timezone {
        id: "America/Winnipeg",
        city: "Winnipeg",
        offset: -6,
    },
    Timezone {
        id: "America/Yakutat",
        city: "Yakutat",
        offset: -9,
    },
    Timezone {
        id: "America/Yellowknife",
        city: "Yellowknife",
        offset: -7,
    },
    Timezone {
        id: "Antarctica/Casey",
        city: "Casey",
        offset: 8,
    },
    Timezone {
        id: "Antarctica/Davis",
        city: "Davis",
        offset: 7,
    },
    Timezone {
        id: "Antarctica/DumontDUrville",
        city: "DumontDUrville",
        offset: 10,
    },
    Timezone {
        id: "Antarctica/Macquarie",
        city: "Macquarie",
        offset: 11,
    },
    Timezone {
        id: "Antarctica/Mawson",
        city: "Mawson",
        offset: 5,
    },
    Timezone {
        id: "Antarctica/McMurdo",
        city: "McMurdo",
        offset: 13,
    },
    Timezone {
        id: "Antarctica/Palmer",
        city: "Palmer",
        offset: -3,
    },
    Timezone {
        id: "Antarctica/Rothera",
        city: "Rothera",
        offset: -3,
    },
    Timezone {
        id: "Antarctica/Syowa",
        city: "Syowa",
        offset: 3,
    },
    Timezone {
        id: "Antarctica/Troll",
        city: "Troll",
        offset: 0,
    },
    Timezone {
        id: "Antarctica/Vostok",
        city: "Vostok",
        offset: 5,
    },
    Timezone {
        id: "Arctic/Longyearbyen",
        city: "Longyearbyen",
        offset: 1,
    },
    Timezone {
        id: "Asia/Aden",
        city: "Aden",
        offset: 3,
    },
    Timezone {
        id: "Asia/Almaty",
        city: "Almaty",
        offset: 5,
    },
    Timezone {
        id: "Asia/Amman",
        city: "Amman",
        offset: 3,
    },
    Timezone {
        id: "Asia/Anadyr",
        city: "Anadyr",
        offset: 12,
    },
    Timezone {
        id: "Asia/Aqtau",
        city: "Aqtau",
        offset: 5,
    },
    Timezone {
        id: "Asia/Aqtobe",
        city: "Aqtobe",
        offset: 5,
    },
    Timezone {
        id: "Asia/Ashgabat",
        city: "Ashgabat",
        offset: 5,
    },
    Timezone {
        id: "Asia/Atyrau",
        city: "Atyrau",
        offset: 5,
    },
    Timezone {
        id: "Asia/Baghdad",
        city: "Baghdad",
        offset: 3,
    },
    Timezone {
        id: "Asia/Bahrain",
        city: "Bahrain",
        offset: 3,
    },
    Timezone {
        id: "Asia/Baku",
        city: "Baku",
        offset: 4,
    },
    Timezone {
        id: "Asia/Bangkok",
        city: "Bangkok",
        offset: 7,
    },
    Timezone {
        id: "Asia/Barnaul",
        city: "Barnaul",
        offset: 7,
    },
    Timezone {
        id: "Asia/Beirut",
        city: "Beirut",
        offset: 2,
    },
    Timezone {
        id: "Asia/Bishkek",
        city: "Bishkek",
        offset: 6,
    },
    Timezone {
        id: "Asia/Brunei",
        city: "Brunei",
        offset: 8,
    },
    Timezone {
        id: "Asia/Chita",
        city: "Chita",
        offset: 9,
    },
    Timezone {
        id: "Asia/Choibalsan",
        city: "Choibalsan",
        offset: 8,
    },
    Timezone {
        id: "Asia/Colombo",
        city: "Colombo",
        offset: 5,
    },
    Timezone {
        id: "Asia/Damascus",
        city: "Damascus",
        offset: 3,
    },
    Timezone {
        id: "Asia/Dhaka",
        city: "Dhaka",
        offset: 6,
    },
    Timezone {
        id: "Asia/Dili",
        city: "Dili",
        offset: 9,
    },
    Timezone {
        id: "Asia/Dubai",
        city: "Dubai",
        offset: 4,
    },
    Timezone {
        id: "Asia/Dushanbe",
        city: "Dushanbe",
        offset: 5,
    },
    Timezone {
        id: "Asia/Famagusta",
        city: "Famagusta",
        offset: 2,
    },
    Timezone {
        id: "Asia/Gaza",
        city: "Gaza",
        offset: 2,
    },
    Timezone {
        id: "Asia/Hebron",
        city: "Hebron",
        offset: 2,
    },
    Timezone {
        id: "Asia/Ho_Chi_Minh",
        city: "Ho Chi Minh",
        offset: 7,
    },
    Timezone {
        id: "Asia/Hong_Kong",
        city: "Hong Kong",
        offset: 8,
    },
    Timezone {
        id: "Asia/Hovd",
        city: "Hovd",
        offset: 7,
    },
    Timezone {
        id: "Asia/Irkutsk",
        city: "Irkutsk",
        offset: 8,
    },
    Timezone {
        id: "Asia/Jakarta",
        city: "Jakarta",
        offset: 7,
    },
    Timezone {
        id: "Asia/Jayapura",
        city: "Jayapura",
        offset: 9,
    },
    Timezone {
        id: "Asia/Jerusalem",
        city: "Jerusalem",
        offset: 2,
    },
    Timezone {
        id: "Asia/Kabul",
        city: "Kabul",
        offset: 4,
    },
    Timezone {
        id: "Asia/Kamchatka",
        city: "Kamchatka",
        offset: 12,
    },
    Timezone {
        id: "Asia/Karachi",
        city: "Karachi",
        offset: 5,
    },
    Timezone {
        id: "Asia/Kathmandu",
        city: "Kathmandu",
        offset: 5,
    },
    Timezone {
        id: "Asia/Khandyga",
        city: "Khandyga",
        offset: 9,
    },
    Timezone {
        id: "Asia/Kolkata",
        city: "Kolkata",
        offset: 5,
    },
    Timezone {
        id: "Asia/Krasnoyarsk",
        city: "Krasnoyarsk",
        offset: 7,
    },
    Timezone {
        id: "Asia/Kuala_Lumpur",
        city: "Kuala Lumpur",
        offset: 8,
    },
    Timezone {
        id: "Asia/Kuching",
        city: "Kuching",
        offset: 8,
    },
    Timezone {
        id: "Asia/Kuwait",
        city: "Kuwait",
        offset: 3,
    },
    Timezone {
        id: "Asia/Macau",
        city: "Macau",
        offset: 8,
    },
    Timezone {
        id: "Asia/Magadan",
        city: "Magadan",
        offset: 11,
    },
    Timezone {
        id: "Asia/Makassar",
        city: "Makassar",
        offset: 8,
    },
    Timezone {
        id: "Asia/Manila",
        city: "Manila",
        offset: 8,
    },
    Timezone {
        id: "Asia/Muscat",
        city: "Muscat",
        offset: 4,
    },
    Timezone {
        id: "Asia/Nicosia",
        city: "Nicosia",
        offset: 2,
    },
    Timezone {
        id: "Asia/Novokuznetsk",
        city: "Novokuznetsk",
        offset: 7,
    },
    Timezone {
        id: "Asia/Novosibirsk",
        city: "Novosibirsk",
        offset: 7,
    },
    Timezone {
        id: "Asia/Omsk",
        city: "Omsk",
        offset: 6,
    },
    Timezone {
        id: "Asia/Oral",
        city: "Oral",
        offset: 5,
    },
    Timezone {
        id: "Asia/Phnom_Penh",
        city: "Phnom Penh",
        offset: 7,
    },
    Timezone {
        id: "Asia/Pontianak",
        city: "Pontianak",
        offset: 7,
    },
    Timezone {
        id: "Asia/Pyongyang",
        city: "Pyongyang",
        offset: 9,
    },
    Timezone {
        id: "Asia/Qatar",
        city: "Qatar",
        offset: 3,
    },
    Timezone {
        id: "Asia/Qostanay",
        city: "Qostanay",
        offset: 5,
    },
    Timezone {
        id: "Asia/Qyzylorda",
        city: "Qyzylorda",
        offset: 5,
    },
    Timezone {
        id: "Asia/Riyadh",
        city: "Riyadh",
        offset: 3,
    },
    Timezone {
        id: "Asia/Sakhalin",
        city: "Sakhalin",
        offset: 11,
    },
    Timezone {
        id: "Asia/Samarkand",
        city: "Samarkand",
        offset: 5,
    },
    Timezone {
        id: "Asia/Seoul",
        city: "Seoul",
        offset: 9,
    },
    Timezone {
        id: "Asia/Shanghai",
        city: "Shanghai",
        offset: 8,
    },
    Timezone {
        id: "Asia/Singapore",
        city: "Singapore",
        offset: 8,
    },
    Timezone {
        id: "Asia/Srednekolymsk",
        city: "Srednekolymsk",
        offset: 11,
    },
    Timezone {
        id: "Asia/Taipei",
        city: "Taipei",
        offset: 8,
    },
    Timezone {
        id: "Asia/Tashkent",
        city: "Tashkent",
        offset: 5,
    },
    Timezone {
        id: "Asia/Tbilisi",
        city: "Tbilisi",
        offset: 4,
    },
    Timezone {
        id: "Asia/Tehran",
        city: "Tehran",
        offset: 3,
    },
    Timezone {
        id: "Asia/Thimphu",
        city: "Thimphu",
        offset: 6,
    },
    Timezone {
        id: "Asia/Tokyo",
        city: "Tokyo",
        offset: 9,
    },
    Timezone {
        id: "Asia/Tomsk",
        city: "Tomsk",
        offset: 7,
    },
    Timezone {
        id: "Asia/Ulaanbaatar",
        city: "Ulaanbaatar",
        offset: 8,
    },
    Timezone {
        id: "Asia/Urumqi",
        city: "Urumqi",
        offset: 6,
    },
    Timezone {
        id: "Asia/Ust-Nera",
        city: "Ust-Nera",
        offset: 10,
    },
    Timezone {
        id: "Asia/Vientiane",
        city: "Vientiane",
        offset: 7,
    },
    Timezone {
        id: "Asia/Vladivostok",
        city: "Vladivostok",
        offset: 10,
    },
    Timezone {
        id: "Asia/Yakutsk",
        city: "Yakutsk",
        offset: 9,
    },
    Timezone {
        id: "Asia/Yangon",
        city: "Yangon",
        offset: 6,
    },
    Timezone {
        id: "Asia/Yekaterinburg",
        city: "Yekaterinburg",
        offset: 5,
    },
    Timezone {
        id: "Asia/Yerevan",
        city: "Yerevan",
        offset: 4,
    },
    Timezone {
        id: "Atlantic/Azores",
        city: "Azores",
        offset: -1,
    },
    Timezone {
        id: "Atlantic/Bermuda",
        city: "Bermuda",
        offset: -4,
    },
    Timezone {
        id: "Atlantic/Canary",
        city: "Canary",
        offset: 0,
    },
    Timezone {
        id: "Atlantic/Cape_Verde",
        city: "Cape Verde",
        offset: -1,
    },
    Timezone {
        id: "Atlantic/Faroe",
        city: "Faroe",
        offset: 0,
    },
    Timezone {
        id: "Atlantic/Madeira",
        city: "Madeira",
        offset: 0,
    },
    Timezone {
        id: "Atlantic/Reykjavik",
        city: "Reykjavik",
        offset: 0,
    },
    Timezone {
        id: "Atlantic/South_Georgia",
        city: "South Georgia",
        offset: -2,
    },
    Timezone {
        id: "Atlantic/St_Helena",
        city: "St Helena",
        offset: 0,
    },
    Timezone {
        id: "Atlantic/Stanley",
        city: "Stanley",
        offset: -3,
    },
    Timezone {
        id: "Australia/Adelaide",
        city: "Adelaide",
        offset: 10,
    },
    Timezone {
        id: "Australia/Brisbane",
        city: "Brisbane",
        offset: 10,
    },
    Timezone {
        id: "Australia/Broken_Hill",
        city: "Broken Hill",
        offset: 10,
    },
    Timezone {
        id: "Australia/Darwin",
        city: "Darwin",
        offset: 9,
    },
    Timezone {
        id: "Australia/Eucla",
        city: "Eucla",
        offset: 8,
    },
    Timezone {
        id: "Australia/Hobart",
        city: "Hobart",
        offset: 11,
    },
    Timezone {
        id: "Australia/Lindeman",
        city: "Lindeman",
        offset: 10,
    },
    Timezone {
        id: "Australia/Lord_Howe",
        city: "Lord Howe",
        offset: 11,
    },
    Timezone {
        id: "Australia/Melbourne",
        city: "Melbourne",
        offset: 11,
    },
    Timezone {
        id: "Australia/Perth",
        city: "Perth",
        offset: 8,
    },
    Timezone {
        id: "Australia/Sydney",
        city: "Sydney",
        offset: 11,
    },
    Timezone {
        id: "Etc/GMT+12",
        city: "GMT+12",
        offset: -12,
    },
    Timezone {
        id: "Etc/UTC",
        city: "UTC",
        offset: 0,
    },
    Timezone {
        id: "Europe/Amsterdam",
        city: "Amsterdam",
        offset: 1,
    },
    Timezone {
        id: "Europe/Andorra",
        city: "Andorra",
        offset: 1,
    },
    Timezone {
        id: "Europe/Astrakhan",
        city: "Astrakhan",
        offset: 4,
    },
    Timezone {
        id: "Europe/Athens",
        city: "Athens",
        offset: 2,
    },
    Timezone {
        id: "Europe/Belgrade",
        city: "Belgrade",
        offset: 1,
    },
    Timezone {
        id: "Europe/Berlin",
        city: "Berlin",
        offset: 1,
    },
    Timezone {
        id: "Europe/Bratislava",
        city: "Bratislava",
        offset: 1,
    },
    Timezone {
        id: "Europe/Brussels",
        city: "Brussels",
        offset: 1,
    },
    Timezone {
        id: "Europe/Bucharest",
        city: "Bucharest",
        offset: 2,
    },
    Timezone {
        id: "Europe/Budapest",
        city: "Budapest",
        offset: 1,
    },
    Timezone {
        id: "Europe/Busingen",
        city: "Busingen",
        offset: 1,
    },
    Timezone {
        id: "Europe/Chisinau",
        city: "Chisinau",
        offset: 2,
    },
    Timezone {
        id: "Europe/Copenhagen",
        city: "Copenhagen",
        offset: 1,
    },
    Timezone {
        id: "Europe/Dublin",
        city: "Dublin",
        offset: 0,
    },
    Timezone {
        id: "Europe/Gibraltar",
        city: "Gibraltar",
        offset: 1,
    },
    Timezone {
        id: "Europe/Guernsey",
        city: "Guernsey",
        offset: 0,
    },
    Timezone {
        id: "Europe/Helsinki",
        city: "Helsinki",
        offset: 2,
    },
    Timezone {
        id: "Europe/Isle_of_Man",
        city: "Isle of Man",
        offset: 0,
    },
    Timezone {
        id: "Europe/Istanbul",
        city: "Istanbul",
        offset: 3,
    },
    Timezone {
        id: "Europe/Jersey",
        city: "Jersey",
        offset: 0,
    },
    Timezone {
        id: "Europe/Kaliningrad",
        city: "Kaliningrad",
        offset: 2,
    },
    Timezone {
        id: "Europe/Kiev",
        city: "Kiev",
        offset: 2,
    },
    Timezone {
        id: "Europe/Kirov",
        city: "Kirov",
        offset: 3,
    },
    Timezone {
        id: "Europe/Lisbon",
        city: "Lisbon",
        offset: 0,
    },
    Timezone {
        id: "Europe/Ljubljana",
        city: "Ljubljana",
        offset: 1,
    },
    Timezone {
        id: "Europe/London",
        city: "London",
        offset: 0,
    },
    Timezone {
        id: "Europe/Luxembourg",
        city: "Luxembourg",
        offset: 1,
    },
    Timezone {
        id: "Europe/Madrid",
        city: "Madrid",
        offset: 1,
    },
    Timezone {
        id: "Europe/Malta",
        city: "Malta",
        offset: 1,
    },
    Timezone {
        id: "Europe/Mariehamn",
        city: "Mariehamn",
        offset: 2,
    },
    Timezone {
        id: "Europe/Minsk",
        city: "Minsk",
        offset: 3,
    },
    Timezone {
        id: "Europe/Monaco",
        city: "Monaco",
        offset: 1,
    },
    Timezone {
        id: "Europe/Moscow",
        city: "Moscow",
        offset: 3,
    },
    Timezone {
        id: "Europe/Oslo",
        city: "Oslo",
        offset: 1,
    },
    Timezone {
        id: "Europe/Paris",
        city: "Paris",
        offset: 1,
    },
    Timezone {
        id: "Europe/Podgorica",
        city: "Podgorica",
        offset: 1,
    },
    Timezone {
        id: "Europe/Prague",
        city: "Prague",
        offset: 1,
    },
    Timezone {
        id: "Europe/Riga",
        city: "Riga",
        offset: 2,
    },
    Timezone {
        id: "Europe/Rome",
        city: "Rome",
        offset: 1,
    },
    Timezone {
        id: "Europe/Samara",
        city: "Samara",
        offset: 4,
    },
    Timezone {
        id: "Europe/San_Marino",
        city: "San Marino",
        offset: 1,
    },
    Timezone {
        id: "Europe/Sarajevo",
        city: "Sarajevo",
        offset: 1,
    },
    Timezone {
        id: "Europe/Saratov",
        city: "Saratov",
        offset: 4,
    },
    Timezone {
        id: "Europe/Simferopol",
        city: "Simferopol",
        offset: 3,
    },
    Timezone {
        id: "Europe/Skopje",
        city: "Skopje",
        offset: 1,
    },
    Timezone {
        id: "Europe/Sofia",
        city: "Sofia",
        offset: 2,
    },
    Timezone {
        id: "Europe/Stockholm",
        city: "Stockholm",
        offset: 1,
    },
    Timezone {
        id: "Europe/Tallinn",
        city: "Tallinn",
        offset: 2,
    },
    Timezone {
        id: "Europe/Tirane",
        city: "Tirane",
        offset: 1,
    },
    Timezone {
        id: "Europe/Ulyanovsk",
        city: "Ulyanovsk",
        offset: 4,
    },
    Timezone {
        id: "Europe/Uzhgorod",
        city: "Uzhgorod",
        offset: 2,
    },
    Timezone {
        id: "Europe/Vaduz",
        city: "Vaduz",
        offset: 1,
    },
    Timezone {
        id: "Europe/Vatican",
        city: "Vatican",
        offset: 1,
    },
    Timezone {
        id: "Europe/Vienna",
        city: "Vienna",
        offset: 1,
    },
    Timezone {
        id: "Europe/Vilnius",
        city: "Vilnius",
        offset: 2,
    },
    Timezone {
        id: "Europe/Volgograd",
        city: "Volgograd",
        offset: 3,
    },
    Timezone {
        id: "Europe/Warsaw",
        city: "Warsaw",
        offset: 1,
    },
    Timezone {
        id: "Europe/Zagreb",
        city: "Zagreb",
        offset: 1,
    },
    Timezone {
        id: "Europe/Zaporozhye",
        city: "Zaporozhye",
        offset: 2,
    },
    Timezone {
        id: "Europe/Zurich",
        city: "Zurich",
        offset: 1,
    },
    Timezone {
        id: "Indian/Antananarivo",
        city: "Antananarivo",
        offset: 3,
    },
    Timezone {
        id: "Indian/Chagos",
        city: "Chagos",
        offset: 6,
    },
    Timezone {
        id: "Indian/Christmas",
        city: "Christmas",
        offset: 7,
    },
    Timezone {
        id: "Indian/Cocos",
        city: "Cocos",
        offset: 6,
    },
    Timezone {
        id: "Indian/Comoro",
        city: "Comoro",
        offset: 3,
    },
    Timezone {
        id: "Indian/Kerguelen",
        city: "Kerguelen",
        offset: 5,
    },
    Timezone {
        id: "Indian/Mahe",
        city: "Mahe",
        offset: 4,
    },
    Timezone {
        id: "Indian/Maldives",
        city: "Maldives",
        offset: 5,
    },
    Timezone {
        id: "Indian/Mauritius",
        city: "Mauritius",
        offset: 4,
    },
    Timezone {
        id: "Indian/Mayotte",
        city: "Mayotte",
        offset: 3,
    },
    Timezone {
        id: "Indian/Reunion",
        city: "Reunion",
        offset: 4,
    },
    Timezone {
        id: "Pacific/Apia",
        city: "Apia",
        offset: 13,
    },
    Timezone {
        id: "Pacific/Auckland",
        city: "Auckland",
        offset: 13,
    },
    Timezone {
        id: "Pacific/Bougainville",
        city: "Bougainville",
        offset: 11,
    },
    Timezone {
        id: "Pacific/Chatham",
        city: "Chatham",
        offset: 13,
    },
    Timezone {
        id: "Pacific/Chuuk",
        city: "Chuuk",
        offset: 10,
    },
    Timezone {
        id: "Pacific/Easter",
        city: "Easter",
        offset: -5,
    },
    Timezone {
        id: "Pacific/Efate",
        city: "Efate",
        offset: 11,
    },
    Timezone {
        id: "Pacific/Fakaofo",
        city: "Fakaofo",
        offset: 13,
    },
    Timezone {
        id: "Pacific/Fiji",
        city: "Fiji",
        offset: 12,
    },
    Timezone {
        id: "Pacific/Funafuti",
        city: "Funafuti",
        offset: 12,
    },
    Timezone {
        id: "Pacific/Galapagos",
        city: "Galapagos",
        offset: -6,
    },
    Timezone {
        id: "Pacific/Gambier",
        city: "Gambier",
        offset: -9,
    },
    Timezone {
        id: "Pacific/Guadalcanal",
        city: "Guadalcanal",
        offset: 11,
    },
    Timezone {
        id: "Pacific/Guam",
        city: "Guam",
        offset: 10,
    },
    Timezone {
        id: "Pacific/Honolulu",
        city: "Honolulu",
        offset: -10,
    },
    Timezone {
        id: "Pacific/Kanton",
        city: "Kanton",
        offset: 13,
    },
    Timezone {
        id: "Pacific/Kiritimati",
        city: "Kiritimati",
        offset: 14,
    },
    Timezone {
        id: "Pacific/Kosrae",
        city: "Kosrae",
        offset: 11,
    },
    Timezone {
        id: "Pacific/Kwajalein",
        city: "Kwajalein",
        offset: 12,
    },
    Timezone {
        id: "Pacific/Majuro",
        city: "Majuro",
        offset: 12,
    },
    Timezone {
        id: "Pacific/Marquesas",
        city: "Marquesas",
        offset: -10,
    },
    Timezone {
        id: "Pacific/Midway",
        city: "Midway",
        offset: -11,
    },
    Timezone {
        id: "Pacific/Nauru",
        city: "Nauru",
        offset: 12,
    },
    Timezone {
        id: "Pacific/Niue",
        city: "Niue",
        offset: -11,
    },
    Timezone {
        id: "Pacific/Norfolk",
        city: "Norfolk",
        offset: 12,
    },
    Timezone {
        id: "Pacific/Noumea",
        city: "Noumea",
        offset: 11,
    },
    Timezone {
        id: "Pacific/Pago_Pago",
        city: "Pago Pago",
        offset: -11,
    },
    Timezone {
        id: "Pacific/Palau",
        city: "Palau",
        offset: 9,
    },
    Timezone {
        id: "Pacific/Pitcairn",
        city: "Pitcairn",
        offset: -8,
    },
    Timezone {
        id: "Pacific/Pohnpei",
        city: "Pohnpei",
        offset: 11,
    },
    Timezone {
        id: "Pacific/Port_Moresby",
        city: "Port Moresby",
        offset: 10,
    },
    Timezone {
        id: "Pacific/Rarotonga",
        city: "Rarotonga",
        offset: -10,
    },
    Timezone {
        id: "Pacific/Saipan",
        city: "Saipan",
        offset: 10,
    },
    Timezone {
        id: "Pacific/Tahiti",
        city: "Tahiti",
        offset: -10,
    },
    Timezone {
        id: "Pacific/Tarawa",
        city: "Tarawa",
        offset: 12,
    },
    Timezone {
        id: "Pacific/Tongatapu",
        city: "Tongatapu",
        offset: 13,
    },
    Timezone {
        id: "Pacific/Wake",
        city: "Wake",
        offset: 12,
    },
    Timezone {
        id: "Pacific/Wallis",
        city: "Wallis",
        offset: 12,
    },
];

/// Representative whole-hour zones used when only an offset is known.
const BY_OFFSET: &[&str] = &[
    "Etc/GMT+12",
    "Pacific/Pago_Pago",
    "Pacific/Honolulu",
    "America/Anchorage",
    "America/Los_Angeles",
    "America/Denver",
    "America/Chicago",
    "America/Bogota",
    "America/Caracas",
    "America/Argentina/Buenos_Aires",
    "Atlantic/South_Georgia",
    "Atlantic/Cape_Verde",
    "Etc/UTC",
    "Europe/Berlin",
    "Africa/Cairo",
    "Asia/Baghdad",
    "Asia/Dubai",
    "Asia/Karachi",
    "Asia/Dhaka",
    "Asia/Bangkok",
    "Asia/Shanghai",
    "Asia/Tokyo",
    "Australia/Brisbane",
    "Australia/Sydney",
    "Pacific/Auckland",
    "Pacific/Tongatapu",
    "Pacific/Kiritimati",
];

pub fn timezone_by_name(name: &str) -> Option<&'static Timezone> {
    TIMEZONES.iter().find(|zone| zone.id == name)
}

pub fn timezone_by_index(index: usize) -> Option<&'static Timezone> {
    TIMEZONES.get(index)
}

/// Representative zone for a fixed offset in MINUTES (the historical
/// signature took whole hours; the minute value is rounded to the nearest
/// hour before consulting the `BY_OFFSET` table).
pub fn timezone_by_offset(offset_min: i16) -> &'static Timezone {
    let hours = (offset_min.clamp(TZ_MIN, TZ_MAX).unsigned_abs() as i32 + 30) / 60;
    let hours = if offset_min < 0 { -hours } else { hours }.clamp(-12, 14);
    let index = (hours + 12) as usize;
    let name = BY_OFFSET.get(index).copied().unwrap_or("Etc/UTC");
    timezone_by_name(name).unwrap_or(&TIMEZONES[0])
}

/// Move through the sorted IANA list, wrapping at both ends.
pub fn step_timezone(zone: &'static str, delta: i8) -> &'static str {
    let index = TIMEZONES
        .iter()
        .position(|item| item.id == zone)
        .unwrap_or(0);
    let span = TIMEZONES.len() as i32;
    let next = (index as i32 + delta as i32).rem_euclid(span) as usize;
    TIMEZONES[next].id
}

/// Serialize timezone-dependent libc calls. `TZ` is process-wide.
pub fn with_timezone_lock<T>(f: impl FnOnce() -> T) -> T {
    let _guard = TZ_LOCK.lock().unwrap_or_else(|error| error.into_inner());
    f()
}

/// Datos TZif parseados de una zona: offset inicial (antes de la primera
/// transición) y lista ordenada `(instante, gmtoff tras el cambio)`.
struct TzData {
    initial_gmtoff: i32,
    transitions: Vec<(i64, i32)>,
}

fn tzif_block(
    bytes: &[u8],
    off: usize,
    time_size: usize,
    counts: (usize, usize, usize, usize, usize, usize),
) -> Option<(TzData, usize)> {
    let (_isut, _isstd, leapcnt, timecnt, typecnt, charcnt) = counts;
    let (isutcnt, isstdcnt) = (counts.0, counts.1);
    let trans_at = off;
    let idx_at = trans_at + timecnt * time_size;
    let ttinfo_at = idx_at + timecnt;
    let total = ttinfo_at + typecnt * 6 + charcnt + leapcnt * (time_size + 4) + isstdcnt + isutcnt;
    if bytes.len() < total {
        return None;
    }
    let read_time = |i: usize| -> Option<i64> {
        if time_size == 8 {
            Some(i64::from_be_bytes(
                bytes[trans_at + i * 8..trans_at + i * 8 + 8]
                    .try_into()
                    .ok()?,
            ))
        } else {
            Some(i32::from_be_bytes(
                bytes[trans_at + i * 4..trans_at + i * 4 + 4]
                    .try_into()
                    .ok()?,
            ) as i64)
        }
    };
    let mut ttinfo: Vec<(i32, u8)> = Vec::with_capacity(typecnt);
    for i in 0..typecnt {
        let o = ttinfo_at + i * 6;
        ttinfo.push((
            i32::from_be_bytes(bytes[o..o + 4].try_into().ok()?),
            bytes[o + 4],
        ));
    }
    let mut transitions: Vec<(i64, i32)> = Vec::with_capacity(timecnt);
    for i in 0..timecnt {
        let gmtoff = ttinfo.get(bytes[idx_at + i] as usize)?.0;
        transitions.push((read_time(i)?, gmtoff));
    }
    let initial = ttinfo
        .iter()
        .find(|(_, isdst)| *isdst == 0)
        .map(|t| t.0)
        .or_else(|| ttinfo.first().map(|t| t.0))?;
    Some((
        TzData {
            initial_gmtoff: initial,
            transitions,
        },
        total - off,
    ))
}

fn parse_tzif(bytes: &[u8]) -> Option<TzData> {
    if bytes.len() < 44 || &bytes[0..4] != b"TZif" {
        return None;
    }
    let counts = |base: usize| -> Option<(usize, usize, usize, usize, usize, usize)> {
        let be32 = |o: usize| -> Option<usize> {
            usize::try_from(u32::from_be_bytes(
                bytes[base + o..base + o + 4].try_into().ok()?,
            ))
            .ok()
        };
        Some((
            be32(20)?,
            be32(24)?,
            be32(28)?,
            be32(32)?,
            be32(36)?,
            be32(40)?,
        ))
    };
    let (v1, v1_len) = tzif_block(bytes, 44, 4, counts(0)?)?;
    if bytes[4] == 0 {
        return Some(v1);
    }
    let off2 = 44 + v1_len;
    if bytes.len() < off2 + 44 {
        return Some(v1);
    }
    let (v2, _len2) = tzif_block(bytes, off2 + 44, 8, counts(off2)?)?;
    Some(v2)
}

fn load_tzif(name: &str) -> Option<TzData> {
    for root in ["/usr/share/zoneinfo", "/etc/zoneinfo"] {
        if let Ok(bytes) = std::fs::read(Path::new(root).join(name)) {
            if let Some(tz) = parse_tzif(&bytes) {
                return Some(tz);
            }
        }
    }
    None
}

/// TZif cacheado por zona (incluye fallos). Sin esto, cada offset en las
/// rutas calientes (cabecera 1 Hz, picker) pagaba dos `tzset()` con
/// relectura del fichero de zona bajo el lock global de TZ.
fn tzdata_for(name: &str) -> Option<std::sync::Arc<TzData>> {
    static CACHE: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<String, Option<std::sync::Arc<TzData>>>>,
    > = std::sync::OnceLock::new();
    let cache = CACHE.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()));
    if let Some(hit) = cache
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .get(name)
    {
        return hit.clone();
    }
    let loaded = load_tzif(name).map(std::sync::Arc::new);
    cache
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .insert(name.to_string(), loaded.clone());
    loaded
}

/// Offset in MINUTES actually in force at a UTC instant, including DST
/// (e.g. Kathmandu +345, St. John's -210 in standard time). Pure
/// arithmetic over the cached TZif transitions: no `tzset()`, no lock,
/// no env mutation — safe to call per frame.
pub fn timezone_offset_at(name: &str, utc_minutes: i64) -> Option<i16> {
    let tz = tzdata_for(name)?;
    let at = utc_minutes * 60;
    let idx = tz.transitions.partition_point(|(when, _)| *when <= at);
    let gmtoff = if idx == 0 {
        tz.initial_gmtoff
    } else {
        tz.transitions[idx - 1].1
    };
    Some((gmtoff / 60).clamp(i32::from(TZ_MIN), i32::from(TZ_MAX)) as i16)
}

/// Apply a zone to this process and to tzset-driven libc calls.
pub fn set_process_timezone(zone: &Timezone) {
    with_timezone_lock(|| {
        let value = if Path::new("/usr/share/zoneinfo").join(zone.id).is_file() {
            zone.id.to_string()
        } else {
            posix_tz(zone.offset as i16 * 60)
        };
        std::env::set_var("TZ", value);
        unsafe { tzset() };
    });
}

/// Print the compact `UTC-5 Bogota` / `UTC+5:45 Kathmandu` label used by
/// the City row. `offset` is in minutes east of UTC.
pub fn timezone_label(zone: &Timezone, offset: i16) -> String {
    let sign = if offset < 0 { '-' } else { '+' };
    let abs = offset.unsigned_abs();
    if abs % 60 == 0 {
        format!("UTC{sign}{} {}", abs / 60, zone.city)
    } else {
        format!("UTC{sign}{}:{:02} {}", abs / 60, abs % 60, zone.city)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn list_contains_the_nextui_reference_zones() {
        for id in [
            "America/Bogota",
            "America/Mexico_City",
            "America/New_York",
            "America/Argentina/Buenos_Aires",
            "Europe/London",
            "Europe/Madrid",
            "Asia/Tokyo",
        ] {
            assert!(timezone_by_name(id).is_some(), "missing {id}");
        }
        assert!(TIMEZONES.windows(2).all(|pair| pair[0].id <= pair[1].id));
    }

    #[test]
    fn labels_include_offset_and_city() {
        let bogota = timezone_by_name("America/Bogota").unwrap();
        assert_eq!(timezone_label(bogota, -300), "UTC-5 Bogota");
        let tokyo = timezone_by_name("Asia/Tokyo").unwrap();
        assert_eq!(timezone_label(tokyo, 540), "UTC+9 Tokyo");
    }

    #[test]
    fn stepping_the_list_wraps() {
        assert_eq!(
            step_timezone(TIMEZONES[0].id, -1),
            TIMEZONES.last().unwrap().id
        );
        assert_eq!(
            step_timezone(TIMEZONES.last().unwrap().id, 1),
            TIMEZONES[0].id
        );
    }

    #[test]
    fn bogota_offset_is_five_hours_west() {
        // 2026-01-15 12:00 UTC. Bogota has no DST, so this is stable.
        let utc = 29_474_640;
        assert_eq!(timezone_offset_at("America/Bogota", utc), Some(-300));
    }

    fn utc_minutes(year: u16, month: u8, day: u8) -> i64 {
        crate::settings::days_from_civil(year, month, day) * 1440 + 720
    }

    #[test]
    fn arithmetic_offsets_apply_dst_rules_without_tzset() {
        let winter = utc_minutes(2026, 1, 15);
        let summer = utc_minutes(2026, 7, 15);
        // Norte: el verano adelanta una hora.
        assert_eq!(timezone_offset_at("America/New_York", winter), Some(-300));
        assert_eq!(timezone_offset_at("America/New_York", summer), Some(-240));
        assert_eq!(timezone_offset_at("Europe/Madrid", winter), Some(60));
        assert_eq!(timezone_offset_at("Europe/Madrid", summer), Some(120));
        assert_eq!(timezone_offset_at("Europe/London", winter), Some(0));
        assert_eq!(timezone_offset_at("Europe/London", summer), Some(60));
        // Hemisferio sur: el DST cae en enero, no en julio.
        assert_eq!(timezone_offset_at("Australia/Sydney", winter), Some(660));
        assert_eq!(timezone_offset_at("Australia/Sydney", summer), Some(600));
        // Sin DST y offsets no horarios, estables todo el año.
        assert_eq!(timezone_offset_at("America/Bogota", summer), Some(-300));
        assert_eq!(timezone_offset_at("Asia/Kathmandu", winter), Some(345));
        assert_eq!(timezone_offset_at("Asia/Kathmandu", summer), Some(345));
        assert_eq!(timezone_offset_at("America/St_Johns", winter), Some(-210));
        assert_eq!(timezone_offset_at("Etc/UTC", summer), Some(0));
    }

    #[test]
    fn arithmetic_offset_is_repeatable_and_unknown_zone_is_none() {
        let at = utc_minutes(2026, 7, 15);
        let first = timezone_offset_at("Europe/Madrid", at);
        let second = timezone_offset_at("Europe/Madrid", at);
        assert_eq!(first, second);
        assert_eq!(first, Some(120));
        assert_eq!(timezone_offset_at("No/Such_Zone", at), None);
    }
}
