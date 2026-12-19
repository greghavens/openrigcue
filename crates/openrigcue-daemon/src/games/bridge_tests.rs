//! The Games page over a fixture Steam installation: which entries ask for configuration because Steam does not
//! start the bridge with them yet, and what the "config" action writes.

use std::fs;
use std::path::PathBuf;

use openrigcue_config::patch::GameStatus;
use openrigcue_config::settings::NetworkPorts;

use super::proton_bridge::{BridgeSetup, BRIDGE_EXE, BRIDGE_RUN};
use super::{GameSetup, GamesError, GamesPage, RowStatus};

pub(crate) const USER: &str = "51410156";
const SECOND_USER: &str = "77";

/// `localconfig.vdf` of the first user: Assetto Corsa with launch options of its own, DiRT Rally 2.0 (a UDP game)
/// with arguments, Assetto Corsa Competizione without any.
const LOCALCONFIG: &str = "\"UserLocalConfigStore\"\n{\n\t\"Software\"\n\t{\n\t\t\"Valve\"\n\t\t{\n\t\t\t\"Steam\"\n\t\t\t{\n\t\t\t\t\"apps\"\n\t\t\t\t{\n\t\t\t\t\t\"244210\"\n\t\t\t\t\t{\n\t\t\t\t\t\t\"LastPlayed\"\t\t\"1794000000\"\n\t\t\t\t\t\t\"LaunchOptions\"\t\t\"gamemoderun %command% -x\"\n\t\t\t\t\t}\n\t\t\t\t\t\"690790\"\n\t\t\t\t\t{\n\t\t\t\t\t\t\"LaunchOptions\"\t\t\"-novid\"\n\t\t\t\t\t}\n\t\t\t\t\t\"805550\"\n\t\t\t\t\t{\n\t\t\t\t\t\t\"LastPlayed\"\t\t\"1\"\n\t\t\t\t\t}\n\t\t\t\t}\n\t\t\t}\n\t\t}\n\t}\n}\n";
const EMPTY_STORE: &str = "\"UserLocalConfigStore\"\n{\n}\n";

pub(crate) struct Fixture {
    _directory: tempfile::TempDir,
    home: PathBuf,
    steam: PathBuf,
    source: PathBuf,
    data: PathBuf,
    proc_root: PathBuf,
}

impl Fixture {
    /// A home with Steam, two Steam users, five installed games and a packaged bridge; no `steam` process.
    pub(crate) fn new() -> Fixture {
        let directory = tempfile::tempdir().unwrap();
        let home = directory.path().join("home");
        let steam = home.join(".local/share/Steam");
        let fixture = Fixture {
            source: directory.path().join("app/usr/lib/openrigcue"),
            data: home.join(".local/share"),
            proc_root: directory.path().join("proc"),
            steam,
            home,
            _directory: directory,
        };
        fixture.app("244210", "Assetto Corsa", "assettocorsa", &["acs.exe"]);
        fixture.app("805550", "Assetto Corsa Competizione", "Assetto Corsa Competizione", &["acc.exe"]);
        fixture.app("1066890", "Automobilista 2", "Automobilista 2", &["AMS2AVX.exe"]);
        fixture.app("227300", "Euro Truck Simulator 2", "Euro Truck Simulator 2", &["bin/win_x64/eurotrucks2.exe"]);
        fixture.app("690790", "DiRT Rally 2.0", "DiRT Rally 2.0", &["dirtrally2.exe"]);
        fixture.write_config(USER, LOCALCONFIG);
        fixture.write_config(SECOND_USER, EMPTY_STORE);
        fs::create_dir_all(&fixture.source).unwrap();
        fs::write(fixture.source.join(BRIDGE_RUN), "#!/bin/bash\nexec \"$@\"\n").unwrap();
        fs::write(fixture.source.join(BRIDGE_EXE), b"MZ bridge 1").unwrap();
        fixture.process("100", "bash");
        fixture
    }

    fn app(&self, id: &str, name: &str, installdir: &str, files: &[&str]) {
        let steamapps = self.steam.join("steamapps");
        for file in files {
            let path = steamapps.join("common").join(installdir).join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, b"MZ").unwrap();
        }
        let manifest = format!(
            "\"AppState\"\n{{\n\t\"appid\"\t\t\"{id}\"\n\t\"name\"\t\t\"{name}\"\n\t\"installdir\"\t\t\"{installdir}\"\n\t\"UserConfig\"\n\t{{\n\t\t\"language\"\t\t\"english\"\n\t}}\n}}\n"
        );
        fs::write(steamapps.join(format!("appmanifest_{id}.acf")), manifest).unwrap();
    }

    fn config_path(&self, user: &str) -> PathBuf {
        self.steam.join("userdata").join(user).join("config/localconfig.vdf")
    }

    fn write_config(&self, user: &str, text: &str) {
        let path = self.config_path(user);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    pub(crate) fn config(&self, user: &str) -> String {
        fs::read_to_string(self.config_path(user)).unwrap()
    }

    pub(crate) fn process(&self, pid: &str, comm: &str) {
        fs::create_dir_all(self.proc_root.join(pid)).unwrap();
        fs::write(self.proc_root.join(pid).join("comm"), format!("{comm}\n")).unwrap();
    }

    fn run(&self) -> PathBuf {
        self.data.join("openrigcue/bridge").join(BRIDGE_RUN)
    }

    pub(crate) fn setup(&self) -> GameSetup {
        GameSetup::discover(&self.home, &NetworkPorts::default()).with_bridge(BridgeSetup::with_locations(
            &self.home,
            Some(&self.source),
            &self.data,
            &self.proc_root,
        ))
    }

    fn status(&self, key: &str) -> RowStatus {
        let rows = self.setup().rows(GamesPage::Pc, &NetworkPorts::default(), &Default::default());
        rows.iter().find(|row| row.key == key).unwrap().status
    }

    fn game_status(&self, game: &str, forced: bool) -> GameStatus {
        self.setup().status(game, forced, &Default::default(), &NetworkPorts::default()).unwrap()
    }

    fn patch(&self, key: &str) -> Result<(), GamesError> {
        self.setup().patch(key, false, &NetworkPorts::default())
    }

    fn leftovers(&self, user: &str) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(self.config_path(user).parent().unwrap())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }
}

/// The config action deploys the bridge and puts the wrapper in front of `%command%` for every Steam user,
/// keeping the options that were there and every other byte of the files.
#[test]
fn config_sets_the_launch_options_of_every_user() {
    let fixture = Fixture::new();
    fixture.patch("ac").unwrap();
    let run = fixture.run();
    let run_text = run.to_str().unwrap();
    assert_eq!(
        fixture.config(USER),
        LOCALCONFIG.replace("\"gamemoderun %command% -x\"", &format!("\"gamemoderun {run_text} %command% -x\""))
    );
    assert_eq!(
        fixture.config(SECOND_USER),
        format!(
            "\"UserLocalConfigStore\"\n{{\n\t\"Software\"\n\t{{\n\t\t\"Valve\"\n\t\t{{\n\t\t\t\"Steam\"\n\t\t\t{{\n\t\t\t\t\"apps\"\n\t\t\t\t{{\n\t\t\t\t\t\"244210\"\n\t\t\t\t\t{{\n\t\t\t\t\t\t\"LaunchOptions\"\t\t\"{run_text} %command%\"\n\t\t\t\t\t}}\n\t\t\t\t}}\n\t\t\t}}\n\t\t}}\n\t}}\n}}\n"
        )
    );
    // The user's files are kept once, and nothing else is left behind.
    assert_eq!(fixture.leftovers(USER), ["localconfig.vdf", "localconfigsrs_bck.vdf"]);
    assert_eq!(
        fs::read_to_string(fixture.config_path(USER).with_file_name("localconfigsrs_bck.vdf")).unwrap(),
        LOCALCONFIG
    );
    assert_eq!(fs::read(&run).unwrap(), fs::read(fixture.source.join(BRIDGE_RUN)).unwrap());
    assert_eq!(fs::read(run.with_file_name(BRIDGE_EXE)).unwrap(), b"MZ bridge 1");

    assert_eq!(fixture.status("ac"), RowStatus::ReadyToPlay);
    assert_eq!(fixture.game_status("ac", false), GameStatus::ReadyToPlay);
    assert_eq!(fixture.status("acc"), RowStatus::Config, "each game is configured on its own");
    // Again: nothing changes, the first backup stays.
    let configured = fixture.config(USER);
    fixture.patch("ac").unwrap();
    assert_eq!(fixture.config(USER), configured);
    fixture.patch("acc").unwrap();
    assert!(fixture.config(USER).contains(&format!(
        "\t\t\t\t\t\t\"LastPlayed\"\t\t\"1\"\n\t\t\t\t\t\t\"LaunchOptions\"\t\t\"{run_text} %command%\"\n"
    )));
    assert!(fixture.config(USER).contains("\"LaunchOptions\"\t\t\"-novid\""), "other games keep their options");
    assert_eq!(
        fs::read_to_string(fixture.config_path(USER).with_file_name("localconfigsrs_bck.vdf")).unwrap(),
        LOCALCONFIG
    );
    assert_eq!(fixture.status("acc"), RowStatus::ReadyToPlay);
}
