use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

struct Fixture {
    root: tempfile::TempDir,
    repository: PathBuf,
    config: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let repository = root.path().join("fork");
        let config = root.path().join("user-config/okf-rs/config.toml");
        fs::create_dir(&repository).unwrap();
        fs::write(repository.join("lib.rs"), "pub fn outside_bundle() {}\n").unwrap();
        fs::write(repository.join(".gitignore"), "target/\n").unwrap();
        Self {
            root,
            repository,
            config,
        }
    }

    fn write_config(&self, text: &str) {
        fs::create_dir_all(self.config.parent().unwrap()).unwrap();
        fs::write(&self.config, text).unwrap();
    }

    fn command(&self, cwd: &Path) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_okf-rs"));
        command
            .current_dir(cwd)
            .env("HOME", self.root.path())
            .env("USERPROFILE", self.root.path())
            .env("XDG_CONFIG_HOME", self.root.path().join("user-config"));
        command
    }

    fn run(&self, args: &[&str]) -> Output {
        self.command(&self.repository).args(args).output().unwrap()
    }

    fn assert_project_directory_untouched(&self) {
        let mut files: Vec<_> = fs::read_dir(&self.repository)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        files.sort();
        assert_eq!(files, [".gitignore", "lib.rs"]);
        assert_eq!(
            fs::read_to_string(self.repository.join(".gitignore")).unwrap(),
            "target/\n"
        );
    }
}

fn success(output: Output) -> String {
    assert!(output.status.success(), "{output:?}");
    String::from_utf8(output.stdout).unwrap()
}

const PROJECT: &str = "[[projects]]\nrepository = '../../fork'\noutput = '../docs/knowledge'\ncache = '../docs/cache/.okf-cache.json'\n";

#[test]
fn xdg_project_can_generate_and_query_without_writing_to_project_directory() {
    let fixture = Fixture::new();
    fixture.write_config(&format!(
        "[[projects]]\nrepository = '../../other'\noutput = 'other-bundle'\ncache = 'other-cache'\n\n{PROJECT}"
    ));
    fs::create_dir(fixture.root.path().join("other")).unwrap();
    let original = fs::read(&fixture.config).unwrap();

    success(fixture.run(&["init"]));
    assert_eq!(fs::read(&fixture.config).unwrap(), original);
    success(fixture.run(&["generate", "--no-cache"]));
    let cache = fixture.root.path().join("docs/cache/.okf-cache.json");
    assert!(!cache.exists());
    success(fixture.run(&["generate"]));
    assert!(cache.is_file());
    assert!(success(fixture.run(&["generate"])).contains("1 reused from cache"));
    success(fixture.run(&["generate", "--check-fresh"]));
    assert!(fixture
        .root
        .path()
        .join("docs/knowledge/index.md")
        .is_file());
    success(fixture.run(&["validate"]));

    let results = success(
        fixture
            .command(fixture.root.path())
            .args(["search", "outside_bundle", "--project", "fork"])
            .output()
            .unwrap(),
    );
    assert!(results.contains("outside_bundle"));
    fixture.assert_project_directory_untouched();
}

#[test]
fn watch_uses_the_registered_bundle_and_cache_paths() {
    let fixture = Fixture::new();
    fixture.write_config(PROJECT);
    let output = fixture.root.path().join("docs/knowledge/index.md");
    let cache = fixture.root.path().join("docs/cache/.okf-cache.json");
    let mut watch = fixture
        .command(&fixture.repository)
        .arg("watch")
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    let written = loop {
        if output.is_file() && fs::read(&cache).is_ok_and(|bytes| !bytes.is_empty()) {
            break true;
        }
        if watch.try_wait().unwrap().is_some() || Instant::now() >= deadline {
            break false;
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let _ = watch.kill();
    let stopped = watch.wait_with_output().unwrap();
    assert!(
        written,
        "watch did not write the bundle and cache: {stopped:?}"
    );
    fixture.assert_project_directory_untouched();
}

#[test]
fn init_xdg_adds_and_updates_a_project_without_rewriting_other_settings() {
    let fixture = Fixture::new();
    let original = "# Keep this comment\n\n[[projects]]\nrepository = '../../other'\noutput = 'kb'\ncache = 'cache.json'\n";
    fixture.write_config(original);
    success(fixture.run(&[
        "init",
        "--xdg",
        "--output",
        "../docs/kb",
        "--cache",
        "../docs/.okf-cache.json",
    ]));
    let registered = fs::read_to_string(&fixture.config).unwrap();
    assert!(registered.starts_with(original), "{registered}");
    let with_comment =
        registered.replace("output = \"../docs/kb\"", "output = \"../docs/kb\" # keep");
    fs::write(&fixture.config, with_comment).unwrap();
    success(fixture.run(&["init", "--output", "../docs/new"]));
    let updated = fs::read_to_string(&fixture.config).unwrap();
    assert!(updated.starts_with(original), "{updated}");
    assert_eq!(updated.matches("[[projects]]").count(), 2);
    assert!(
        updated.contains("output = \"../docs/new\" # keep"),
        "{updated}"
    );
    success(fixture.run(&["generate"]));
    assert!(fixture.root.path().join("docs/new/index.md").is_file());
    assert!(fixture.root.path().join("docs/.okf-cache.json").is_file());
    fixture.assert_project_directory_untouched();
}

#[test]
fn init_xdg_uses_home_when_xdg_config_home_is_missing_empty_or_relative() {
    for xdg in [None, Some(""), Some("not-absolute")] {
        let fixture = Fixture::new();
        let mut command = fixture.command(&fixture.repository);
        if let Some(value) = xdg {
            command.env("XDG_CONFIG_HOME", value);
        } else {
            command.env_remove("XDG_CONFIG_HOME");
        }
        success(
            command
                .args([
                    "init",
                    "--xdg",
                    "--output",
                    "../docs/kb",
                    "--cache",
                    "../docs/cache.json",
                ])
                .output()
                .unwrap(),
        );
        assert!(fixture
            .root
            .path()
            .join(".config/okf-rs/config.toml")
            .is_file());
        assert!(!fixture.config.exists());
        fixture.assert_project_directory_untouched();
    }
}

#[test]
fn unregistered_projects_keep_local_defaults_and_explicit_output_still_wins() {
    let fixture = Fixture::new();
    fixture.write_config(PROJECT);
    fs::write(
        fixture.repository.join("okf.toml"),
        "output = 'old-bundle'\n",
    )
    .unwrap();
    fs::create_dir(fixture.root.path().join("other")).unwrap();
    success(fixture.run(&["init", "../other", "--no-agent-files"]));
    assert!(fixture.root.path().join("other/okf.toml").is_file());
    success(fixture.run(&["generate", "../other"]));
    assert!(fixture.root.path().join("other/.okf-cache.json").is_file());

    success(fixture.run(&["generate", "--output", "../explicit"]));
    assert!(fixture.root.path().join("explicit/index.md").is_file());
    assert!(!fixture.root.path().join("docs/knowledge").exists());
    assert!(fixture
        .root
        .path()
        .join("docs/cache/.okf-cache.json")
        .is_file());
    success(fixture.run(&["generate"]));
    assert!(fixture
        .root
        .path()
        .join("docs/knowledge/index.md")
        .is_file());
    assert!(!fixture.repository.join("old-bundle").exists());
    assert!(!fixture.repository.join(".okf-cache.json").exists());
}

#[test]
fn bad_user_configuration_never_falls_back_to_writing_in_the_project_directory() {
    for (config, message) in [
        ("[[projects]".to_owned(), "failed to parse"),
        (PROJECT.replace("cache =", "unknown ="), "projects[0].cache"),
        (format!("{PROJECT}\n{PROJECT}"), "multiple projects match"),
    ] {
        let fixture = Fixture::new();
        fixture.write_config(&config);
        for args in [["init"], ["generate"], ["validate"]] {
            let output = fixture.run(&args);
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(!output.status.success());
            assert!(stderr.contains(message), "{stderr}");
        }
        fixture.assert_project_directory_untouched();
    }
}
