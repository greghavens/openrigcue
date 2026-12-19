//! The Games page over a fixture Steam installation with NoLimits 2: the entry asks for configuration until its
//! launch options start the game's telemetry server, and the "config" action writes them.

use std::fs;
use std::path::PathBuf;

use openrigcue_config::patch::GameStatus;
use openrigcue_config::settings::NetworkPorts;

use super::steam::tests::{fake_process, LOCALCONFIG};
use super::steam_arguments::ArgumentSetup;
use super::{GameSetup, GamesError, GamesPage, RowStatus};

const APP: &str = "301320";
const ARGUMENTS: &str = "--telemetry --telemetryport=15151";

struct Fixture {
    _directory: tempfile::TempDir,
    home: PathBuf,
    steam: PathBuf,
    proc_root: PathBuf,
}

impl Fixture {
    /// Steam with NoLimits 2 installed and two users: `42` with launch options for the game, `77` without.
    fn new() -> Fixture {
        let directory = tempfile::tempdir().unwrap();
        let home = directory.path().join("home");
        let steam = home.join(".local/share/Steam");
        let fixture = Fixture { proc_root: directory.path().join("proc"), steam, home, _directory: directory };
        let common = fixture.steam.join("steamapps/common/NoLimits 2");
        fs::create_dir_all(&common).unwrap();
        fs::write(
            fixture.steam.join(format!("steamapps/appmanifest_{APP}.acf")),
            format!("\"AppState\"\n{{\n\t\"appid\"\t\t\"{APP}\"\n\t\"name\"\t\t\"NoLimits 2 Roller Coaster Simulation\"\n\t\"installdir\"\t\t\"NoLimits 2\"\n}}\n"),
        )
        .unwrap();
        fixture.write_config("42", &LOCALCONFIG.replace("244210", APP));
        fixture.write_config("77", LOCALCONFIG);
        fake_process(&fixture.proc_root, 100, "bash", 'S');
        fixture
    }

    fn write_config(&self, user: &str, text: &str) {
        let path = self.steam.join("userdata").join(user).join("config/localconfig.vdf");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn config(&self, user: &str) -> String {
        fs::read_to_string(self.steam.join("userdata").join(user).join("config/localconfig.vdf")).unwrap()
    }

    fn setup(&self) -> GameSetup {
        GameSetup::discover(&self.home, &NetworkPorts::default())
            .with_arguments(ArgumentSetup::with_proc_root(&self.proc_root))
    }

    fn status(&self, key: &str, ports: &NetworkPorts) -> RowStatus {
        let rows = self.setup().rows(GamesPage::Pc, ports, &Default::default());
        rows.iter().find(|row| row.key == key).unwrap().status
    }
}

/// The entry asks for configuration; while Steam runs the action is refused and offers the line to paste; then it
/// adds the arguments for every user, keeping their options, and the game is ready. A port change asks again and
/// replaces the old port.
#[test]
fn nolimits2_setup_writes_its_telemetry_arguments_to_steam() {
    let fixture = Fixture::new();
    let ports = NetworkPorts::default();
    assert_eq!(fixture.status("nl2_steam", &ports), RowStatus::Config);
    assert_eq!(
        fixture.status("nl2", &ports),
        RowStatus::Instructions,
        "the entry outside Steam keeps its instructions"
    );
    assert_eq!(fixture.setup().status("nl2", false, &Default::default(), &ports).unwrap(), GameStatus::NotPatched);

    fake_process(&fixture.proc_root, 200, "steam", 'S');
    assert!(matches!(fixture.setup().patch("nl2_steam", false, &ports), Err(GamesError::SteamRunning)));
    assert_eq!(
        fixture.setup().argument_launch_options("nl2_steam", &ports),
        Some(format!("WINEDLLOVERRIDES=\"dinput8=n,b\" %command% -x {ARGUMENTS}"))
    );
    fs::remove_dir_all(fixture.proc_root.join("200")).unwrap();

    fixture.setup().patch("nl2_steam", false, &ports).unwrap();
    assert!(fixture
        .config("42")
        .contains(&format!("\"LaunchOptions\"\t\t\"WINEDLLOVERRIDES=\\\"dinput8=n,b\\\" %command% -x {ARGUMENTS}\"")));
    assert!(fixture
        .config("77")
        .contains(&format!("\"{APP}\"\n\t\t\t\t\t{{\n\t\t\t\t\t\t\"LaunchOptions\"\t\t\"{ARGUMENTS}\"")));
    assert!(fixture.config("77").contains("\"LaunchOptions\"\t\t\"WINEDLLOVERRIDES"), "other games keep their options");
    assert_eq!(fixture.status("nl2_steam", &ports), RowStatus::ReadyToPlay);
    assert_eq!(fixture.setup().status("nl2", false, &Default::default(), &ports).unwrap(), GameStatus::ReadyToPlay);

    let mut moved = NetworkPorts::default();
    moved.set("nl2", 15200);
    assert_eq!(fixture.status("nl2_steam", &moved), RowStatus::Config);
    fixture.setup().patch("nl2_steam", false, &moved).unwrap();
    assert!(fixture.config("77").contains("\"LaunchOptions\"\t\t\"--telemetry --telemetryport=15200\""));
    assert_eq!(fixture.status("nl2_steam", &moved), RowStatus::ReadyToPlay);
}
