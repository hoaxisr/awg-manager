//! Автономные детерминированные тесты системной загрузки файлов `tproxy`
//! (`B31`, `B53`, `B55`, `B56`).
//!
//! Используются только изолированные временные файлы: без сети, изменения окружения
//! и привилегий. Значения секретов и ключа не выводятся в сообщения проверок.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use awgm_mod_telegram::CarrierMode;
use awgm_mod_telegram::tproxy_files::{
    MAX_TPROXY_CONFIG_BYTES, MAX_TPROXY_PROFILES_BYTES, TproxyFilesError, load_tproxy_files,
};

const SECRET_A: &str = "000102030405060708090a0b0c0d0e0f";
const SECRET_B: &str = "101112131415161718191a1b1c1d1e1f";

static NEXT_TEMP_ID: AtomicU64 = AtomicU64::new(0);

struct TestDir {
    path: PathBuf,
}

impl TestDir {
    fn new() -> Self {
        loop {
            let id = NEXT_TEMP_ID.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "awgm-tproxy-files-{}-{id}",
                std::process::id()
            ));
            match fs::create_dir(&path) {
                Ok(()) => return Self { path },
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(err) => panic!("не удалось создать временный каталог: {err}"),
            }
        }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

#[cfg(unix)]
fn set_mode(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(mode))
        .expect("установка прав тестового файла");
}

#[cfg(not(unix))]
fn set_mode(_path: &Path, _mode: u32) {}

fn write_file(path: &Path, content: &[u8], mode: u32) {
    fs::write(path, content).expect("запись тестового файла");
    set_mode(path, mode);
}

fn token_bytes() -> [u8; 32] {
    std::array::from_fn(|index| u8::try_from(index + 1).expect("индекс в пределах u8"))
}

fn profile_json(name: &str, secret: &str) -> String {
    format!(
        r#"{{"profiles":[{{"name":"{name}","secret":"{secret}","backend":"127.0.0.1:2398"}}]}}"#
    )
}

struct Fixture {
    dir: TestDir,
    config: PathBuf,
    public: PathBuf,
    profiles: PathBuf,
    token_key: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let dir = TestDir::new();
        let root = dir.path();
        let public = root.join("public");
        fs::create_dir(&public).expect("каталог public");
        write_file(&public.join("index.html"), b"site", 0o600);
        let profiles = root.join("profiles.json");
        write_file(&profiles, profile_json("default", SECRET_A).as_bytes(), 0o600);
        let token_key = root.join("token.key");
        write_file(&token_key, &token_bytes(), 0o600);
        let config = root.join("config.json");
        let content = r#"{"public_hostname":"proxy.example.com","public_dir":"public","profiles_file":"profiles.json"}"#;
        write_file(&config, content.as_bytes(), 0o600);
        Self {
            dir,
            config,
            public,
            profiles,
            token_key,
        }
    }

    fn path_string(path: &Path) -> String {
        path.to_str().expect("UTF-8 путь").to_owned()
    }
}

#[test]
fn exec10_load_resolves_defaults_relative_paths_and_override() {
    let fx = Fixture::new();
    let loaded = load_tproxy_files(&fx.config, None, None).expect("валидная конфигурация");
    assert_eq!(loaded.config().public_dir, Fixture::path_string(&fx.public));
    assert_eq!(loaded.config().profiles_file, Fixture::path_string(&fx.profiles));
    assert_eq!(
        loaded.config().token_key_file,
        Fixture::path_string(&fx.token_key)
    );
    assert_eq!(loaded.config().listen, "127.0.0.1:8080");
    assert_eq!(loaded.config().admin_listen, "127.0.0.1:8081");
    assert_eq!(loaded.config().static_routes, "legacy");
    assert_eq!(loaded.config().limits.max_body_bytes, 2 * 1024 * 1024);
    assert_eq!(loaded.config().timeouts.reconnect_grace, "2m");
    assert_eq!(loaded.config().public_hostname, "proxy.example.com");

    assert_eq!(loaded.profiles().len(), 1);
    assert_eq!(loaded.profiles()[0].name, "default");
    assert_eq!(loaded.profiles()[0].carrier_mode, CarrierMode::Https);
    assert_eq!(
        loaded.profiles()[0].limits.max_sessions,
        loaded.config().limits.max_sessions_global
    );
    assert_eq!(
        loaded.profiles()[0].limits.max_streams,
        loaded.config().limits.max_streams_global
    );
    assert_eq!(
        loaded.profiles()[0].limits.max_backend_dials_in_flight,
        loaded.config().limits.max_backend_dials_in_flight
    );
    assert_eq!(
        loaded.profiles()[0].limits.max_streams_per_session,
        loaded.config().limits.max_streams_per_session
    );
    assert!(loaded.token_key().expose() == &token_bytes(), "ключ токенов изменён при чтении");
    let token_key = loaded.token_key();
    assert_eq!(format!("{token_key:?}"), "TokenKey([REDACTED])");
    assert!(!format!("{loaded:?}").contains("[1, 2, 3, 4"));

    let alt = fx.dir.path().join("alt-profiles.json");
    write_file(&alt, profile_json("alt", SECRET_B).as_bytes(), 0o600);
    let overridden =
        load_tproxy_files(&fx.config, Some(&alt), None).expect("валидное переопределение");
    assert_eq!(overridden.config().profiles_file, Fixture::path_string(&alt));
    assert_eq!(overridden.profiles().len(), 1);
    assert_eq!(overridden.profiles()[0].name, "alt");
    assert_eq!(overridden.config().public_dir, loaded.config().public_dir);
    assert_eq!(overridden.config().token_key_file, loaded.config().token_key_file);

    let empty_override = load_tproxy_files(&fx.config, Some(Path::new("")), None)
        .expect("пустое переопределение игнорируется");
    assert_eq!(
        empty_override.config().profiles_file,
        loaded.config().profiles_file
    );
}

#[test]
fn exec10_profiles_override_satisfies_missing_profiles_file() {
    let fx = Fixture::new();
    write_file(
        &fx.config,
        br#"{"public_hostname":"proxy.example.com","public_dir":"public"}"#,
        0o600,
    );
    assert_eq!(
        load_tproxy_files(&fx.config, None, None),
        Err(TproxyFilesError::InvalidConfig)
    );

    let alt = fx.dir.path().join("alt-profiles.json");
    write_file(&alt, profile_json("alt", SECRET_B).as_bytes(), 0o600);
    let loaded = load_tproxy_files(&fx.config, Some(&alt), None)
        .expect("переопределение при отсутствии profiles_file");
    assert_eq!(loaded.config().profiles_file, Fixture::path_string(&alt));
    assert_eq!(loaded.profiles().len(), 1);
    assert_eq!(loaded.profiles()[0].name, "alt");
}

#[test]
fn exec10_load_cleans_relative_paths_from_config_directory() {
    let fx = Fixture::new();
    let conf_dir = fx.dir.path().join("conf");
    fs::create_dir(&conf_dir).expect("каталог conf");
    let conf_key = conf_dir.join("token.key");
    write_file(&conf_key, &token_bytes(), 0o600);
    let sub_config = conf_dir.join("config.json");
    write_file(
        &sub_config,
        br#"{"public_hostname":"proxy.example.com","public_dir":"../public","profiles_file":"../profiles.json"}"#,
        0o600,
    );

    let loaded = load_tproxy_files(&sub_config, None, None).expect("загрузка из подкаталога");
    assert_eq!(loaded.config().public_dir, Fixture::path_string(&fx.public));
    assert_eq!(loaded.config().profiles_file, Fixture::path_string(&fx.profiles));
    assert_eq!(
        loaded.config().token_key_file,
        Fixture::path_string(&conf_key)
    );
    assert!(loaded.token_key().expose() == &token_bytes(), "ключ токенов изменён при чтении");

    fs::remove_file(&conf_key).expect("удаление ключа в conf");
    assert_eq!(
        load_tproxy_files(&sub_config, None, None),
        Err(TproxyFilesError::TokenKeyFile)
    );
}

#[test]
fn exec10_load_keeps_absolute_paths() {
    let fx = Fixture::new();
    let conf_dir = fx.dir.path().join("conf");
    fs::create_dir(&conf_dir).expect("каталог conf");
    let sub_config = conf_dir.join("config.json");
    let content = serde_json::json!({
        "public_hostname": "proxy.example.com",
        "public_dir": Fixture::path_string(&fx.public),
        "profiles_file": Fixture::path_string(&fx.profiles),
        "token_key_file": Fixture::path_string(&fx.token_key),
    })
    .to_string();
    write_file(&sub_config, content.as_bytes(), 0o600);

    let loaded = load_tproxy_files(&sub_config, None, None).expect("абсолютные пути");
    assert_eq!(loaded.config().public_dir, Fixture::path_string(&fx.public));
    assert_eq!(loaded.config().profiles_file, Fixture::path_string(&fx.profiles));
    assert_eq!(
        loaded.config().token_key_file,
        Fixture::path_string(&fx.token_key)
    );
}

#[test]
fn exec10_rejects_strict_config_and_profile_errors() {
    let fx = Fixture::new();
    let bad_configs = [
        r#"{"public_hostname":"proxy.example.com","public_dir":"public","profiles_file":"profiles.json","unknown":true}"#,
        r#"{"public_hostname":"proxy.example.com","public_dir":"public","profiles_file":"profiles.json"}{}"#,
        r#"{"public_hostname":"Proxy.example.com","public_dir":"public","profiles_file":"profiles.json"}"#,
        r#"{"public_hostname":"127.0.0.1","public_dir":"public","profiles_file":"profiles.json"}"#,
        r#"{"public_hostname":"proxy.example.com","base_path":"a//b","public_dir":"public","profiles_file":"profiles.json"}"#,
        r#"{"public_hostname":"proxy.example.com","profiles_file":"profiles.json"}"#,
        r#"{"public_hostname":"proxy.example.com","public_dir":"missing","profiles_file":"profiles.json"}"#,
        r#"{"public_hostname":"proxy.example.com","public_dir":"public","profiles_file":"profiles.json","limits":{"carrier_batch_bytes":3145728,"max_body_bytes":4194304}}"#,
        r#"{"public_hostname":"proxy.example.com","public_dir":"public","profiles_file":"profiles.json","limits":{"max_header_bytes":100}}"#,
    ];
    for content in bad_configs {
        write_file(&fx.config, content.as_bytes(), 0o600);
        assert_eq!(
            load_tproxy_files(&fx.config, None, None),
            Err(TproxyFilesError::InvalidConfig)
        );
    }

    write_file(
        &fx.config,
        br#"{"public_hostname":"proxy.example.com","public_dir":"public","profiles_file":"profiles.json"}"#,
        0o600,
    );
    let bad_profiles = [
        format!(
            r#"{{"profiles":[{{"name":"default","secret":"{SECRET_A}","backend":"127.0.0.1:2398","extra":1}}]}}"#
        ),
        format!(
            r#"{{"profiles":[{{"name":"default","secret":"{SECRET_A}","backend":"127.0.0.1:2398"}}]}}{{}}"#
        ),
        r#"{"profiles":[]}"#.to_owned(),
        format!(
            r#"{{"profiles":[{{"name":"default","secret":"{SECRET_A}","backend":"127.0.0.1:2398"}},{{"name":"default","secret":"{SECRET_B}","backend":"127.0.0.1:2398"}}]}}"#
        ),
        format!(
            r#"{{"profiles":[{{"name":"one","secret":"{SECRET_A}","backend":"127.0.0.1:2398"}},{{"name":"two","secret":"{SECRET_A}","backend":"127.0.0.1:2398"}}]}}"#
        ),
        format!(
            r#"{{"profiles":[{{"name":"default","secret":"{SECRET_A}","backend":"127.0.0.1:2398","carrier_mode":"unknown"}}]}}"#
        ),
        format!(
            r#"{{"profiles":[{{"name":"default","secret":"{SECRET_A}","backend":"192.0.2.1:2398"}}]}}"#
        ),
        format!(
            r#"{{"profiles":[{{"name":"default","secret":"{SECRET_A}","backend":"127.0.0.1:2398","limits":{{"max_streams":5000}}}}]}}"#
        ),
        r#"{"profiles":[{"name":"default","secret":"not-a-valid-secret","backend":"127.0.0.1:2398"}]}"#.to_owned(),
    ];
    for content in &bad_profiles {
        write_file(&fx.profiles, content.as_bytes(), 0o600);
        assert_eq!(
            load_tproxy_files(&fx.config, None, None),
            Err(TproxyFilesError::InvalidProfiles)
        );
    }

    let sensitive = "ZZZZ-sensitive-profile-value-ZZZZ";
    let bad_secret = profile_json("default", sensitive);
    write_file(&fx.profiles, bad_secret.as_bytes(), 0o600);
    let error = load_tproxy_files(&fx.config, None, None)
        .expect_err("некорректный секрет должен отклоняться");
    assert_eq!(error, TproxyFilesError::InvalidProfiles);
    assert!(!error.to_string().contains(sensitive));
    assert!(!format!("{error:?}").contains(sensitive));
}

#[cfg(unix)]
#[test]
fn exec10_profiles_permissions_and_credentials_directory() {
    let fx = Fixture::new();
    set_mode(&fx.profiles, 0o600);
    assert!(load_tproxy_files(&fx.config, None, None).is_ok());
    for mode in [0o640, 0o604, 0o644, 0o660] {
        set_mode(&fx.profiles, mode);
        assert_eq!(
            load_tproxy_files(&fx.config, None, None),
            Err(TproxyFilesError::ProfilesPermissions),
            "режим {mode:o} должен отклоняться вне каталога credentials"
        );
    }

    let creds = fx.dir.path().join("credentials");
    fs::create_dir(&creds).expect("каталог credentials");
    let cred_profiles = creds.join("profiles.json");
    write_file(
        &cred_profiles,
        profile_json("default", SECRET_A).as_bytes(),
        0o444,
    );
    write_file(
        &fx.config,
        br#"{"public_hostname":"proxy.example.com","public_dir":"public","profiles_file":"credentials/profiles.json"}"#,
        0o600,
    );
    assert_eq!(
        load_tproxy_files(&fx.config, None, None),
        Err(TproxyFilesError::ProfilesPermissions)
    );
    assert!(load_tproxy_files(&fx.config, None, Some(&creds)).is_ok());

    for mode in [0o644, 0o640, 0o440] {
        set_mode(&cred_profiles, mode);
        assert!(
            load_tproxy_files(&fx.config, None, Some(&creds)).is_ok(),
            "режим {mode:o} должен приниматься в каталоге credentials"
        );
    }
    for mode in [0o664, 0o755, 0o660] {
        set_mode(&cred_profiles, mode);
        assert_eq!(
            load_tproxy_files(&fx.config, None, Some(&creds)),
            Err(TproxyFilesError::ProfilesPermissions),
            "режим {mode:o} должен отклоняться в каталоге credentials"
        );
    }

    set_mode(&cred_profiles, 0o644);
    assert_eq!(
        load_tproxy_files(&fx.config, None, Some(Path::new("credentials"))),
        Err(TproxyFilesError::ProfilesPermissions)
    );
    assert_eq!(
        load_tproxy_files(&fx.config, None, Some(Path::new(""))),
        Err(TproxyFilesError::ProfilesPermissions)
    );
    let creds_dot = creds.join(".");
    assert!(load_tproxy_files(&fx.config, None, Some(&creds_dot)).is_ok());
}

#[test]
fn exec10_token_key_validation_nonregular_and_permissions() {
    let fx = Fixture::new();
    fs::remove_file(&fx.token_key).expect("удаление ключа");
    assert_eq!(
        load_tproxy_files(&fx.config, None, None),
        Err(TproxyFilesError::TokenKeyFile)
    );

    for size in [0usize, 31, 33] {
        let content = vec![7u8; size];
        write_file(&fx.token_key, &content, 0o600);
        assert_eq!(
            load_tproxy_files(&fx.config, None, None),
            Err(TproxyFilesError::TokenKeyFile)
        );
    }

    write_file(&fx.token_key, &token_bytes(), 0o600);
    let loaded = load_tproxy_files(&fx.config, None, None).expect("валидный ключ");
    assert!(loaded.token_key().expose() == &token_bytes(), "ключ токенов изменён при чтении");

    fs::remove_file(&fx.token_key).expect("удаление ключа");
    fs::create_dir(&fx.token_key).expect("каталог вместо ключа");
    assert_eq!(
        load_tproxy_files(&fx.config, None, None),
        Err(TproxyFilesError::TokenKeyFile)
    );
    fs::remove_dir(&fx.token_key).expect("удаление каталога ключа");

    #[cfg(unix)]
    {
        write_file(&fx.token_key, &token_bytes(), 0o600);
        for mode in [0o640, 0o604, 0o644, 0o660] {
            set_mode(&fx.token_key, mode);
            assert_eq!(
                load_tproxy_files(&fx.config, None, None),
                Err(TproxyFilesError::TokenKeyPermissions),
                "режим ключа {mode:o} должен отклоняться"
            );
        }
        set_mode(&fx.token_key, 0o600);
        assert!(load_tproxy_files(&fx.config, None, None).is_ok());

        let creds = fx.dir.path().join("credentials");
        fs::create_dir(&creds).expect("каталог credentials");
        let cred_key = creds.join("token.key");
        write_file(&cred_key, &token_bytes(), 0o444);
        write_file(
            &fx.config,
            br#"{"public_hostname":"proxy.example.com","public_dir":"public","profiles_file":"profiles.json","token_key_file":"credentials/token.key"}"#,
            0o600,
        );
        assert_eq!(
            load_tproxy_files(&fx.config, None, Some(&creds)),
            Err(TproxyFilesError::TokenKeyPermissions)
        );
        set_mode(&cred_key, 0o600);
        assert!(load_tproxy_files(&fx.config, None, Some(&creds)).is_ok());
    }
}

#[cfg(unix)]
#[test]
fn exec10_rejects_symlinks_for_config_profiles_and_token_key() {
    use std::os::unix::fs::symlink;

    let fx = Fixture::new();
    let root = fx.dir.path();

    let real_config = root.join("real-config.json");
    fs::rename(&fx.config, &real_config).expect("перенос конфигурации");
    symlink(&real_config, &fx.config).expect("симлинк конфигурации");
    assert_eq!(
        load_tproxy_files(&fx.config, None, None),
        Err(TproxyFilesError::ConfigFile)
    );
    fs::remove_file(&fx.config).expect("удаление симлинка конфигурации");
    fs::rename(&real_config, &fx.config).expect("возврат конфигурации");

    let real_profiles = root.join("real-profiles.json");
    fs::rename(&fx.profiles, &real_profiles).expect("перенос профилей");
    symlink(&real_profiles, &fx.profiles).expect("симлинк профилей");
    assert_eq!(
        load_tproxy_files(&fx.config, None, None),
        Err(TproxyFilesError::ProfilesFile)
    );
    fs::remove_file(&fx.profiles).expect("удаление симлинка профилей");
    fs::rename(&real_profiles, &fx.profiles).expect("возврат профилей");

    let real_key = root.join("real-token.key");
    write_file(&real_key, &token_bytes(), 0o600);
    fs::remove_file(&fx.token_key).expect("удаление ключа");
    symlink(&real_key, &fx.token_key).expect("симлинк ключа");
    assert_eq!(
        load_tproxy_files(&fx.config, None, None),
        Err(TproxyFilesError::TokenKeyFile)
    );
    fs::remove_file(&fx.token_key).expect("удаление симлинка ключа");
    write_file(&fx.token_key, &token_bytes(), 0o600);

    let real_dir = root.join("real-dir");
    fs::create_dir(&real_dir).expect("реальный каталог");
    write_file(&real_dir.join("token.key"), &token_bytes(), 0o600);
    write_file(
        &real_dir.join("profiles.json"),
        profile_json("alt", SECRET_B).as_bytes(),
        0o600,
    );
    let linked_dir = root.join("linked-dir");
    symlink(&real_dir, &linked_dir).expect("симлинк каталога");

    let config_with_links = root.join("config-links.json");
    write_file(
        &config_with_links,
        br#"{"public_hostname":"proxy.example.com","public_dir":"public","profiles_file":"linked-dir/profiles.json","token_key_file":"linked-dir/token.key"}"#,
        0o600,
    );
    assert_eq!(
        load_tproxy_files(&config_with_links, None, None),
        Err(TproxyFilesError::ProfilesFile)
    );
    write_file(
        &config_with_links,
        br#"{"public_hostname":"proxy.example.com","public_dir":"public","profiles_file":"profiles.json","token_key_file":"linked-dir/token.key"}"#,
        0o600,
    );
    assert_eq!(
        load_tproxy_files(&config_with_links, None, None),
        Err(TproxyFilesError::TokenKeyFile)
    );
}

#[test]
fn exec10_bounded_reads_and_nonregular_files() {
    let fx = Fixture::new();

    let mut oversized_config = br#"{"public_hostname":"proxy.example.com","public_dir":"public","profiles_file":"profiles.json"}"#.to_vec();
    oversized_config.resize(MAX_TPROXY_CONFIG_BYTES + 1, b' ');
    write_file(&fx.config, &oversized_config, 0o600);
    assert_eq!(
        load_tproxy_files(&fx.config, None, None),
        Err(TproxyFilesError::ConfigFile)
    );

    let mut oversized_profiles = profile_json("default", SECRET_A).into_bytes();
    oversized_profiles.resize(MAX_TPROXY_PROFILES_BYTES + 1, b' ');
    write_file(&fx.profiles, &oversized_profiles, 0o600);
    write_file(
        &fx.config,
        br#"{"public_hostname":"proxy.example.com","public_dir":"public","profiles_file":"profiles.json"}"#,
        0o600,
    );
    assert_eq!(
        load_tproxy_files(&fx.config, None, None),
        Err(TproxyFilesError::ProfilesFile)
    );

    let dir_as_config = fx.dir.path().join("config-dir");
    fs::create_dir(&dir_as_config).expect("каталог вместо конфигурации");
    assert_eq!(
        load_tproxy_files(&dir_as_config, None, None),
        Err(TproxyFilesError::ConfigFile)
    );

    let dir_as_profiles = fx.dir.path().join("profiles-dir");
    fs::create_dir(&dir_as_profiles).expect("каталог вместо профилей");
    write_file(
        &fx.config,
        br#"{"public_hostname":"proxy.example.com","public_dir":"public","profiles_file":"profiles-dir"}"#,
        0o600,
    );
    assert_eq!(
        load_tproxy_files(&fx.config, None, None),
        Err(TproxyFilesError::ProfilesFile)
    );

    assert_eq!(
        load_tproxy_files(&fx.dir.path().join("missing.json"), None, None),
        Err(TproxyFilesError::ConfigFile)
    );

    write_file(&fx.config, &[0xff, 0xfe, 0xfd], 0o600);
    assert_eq!(
        load_tproxy_files(&fx.config, None, None),
        Err(TproxyFilesError::InvalidConfig)
    );
    write_file(
        &fx.config,
        br#"{"public_hostname":"proxy.example.com","public_dir":"public","profiles_file":"profiles.json"}"#,
        0o600,
    );
    write_file(&fx.profiles, &[0xff, 0xfe, 0xfd], 0o600);
    assert_eq!(
        load_tproxy_files(&fx.config, None, None),
        Err(TproxyFilesError::InvalidProfiles)
    );
}

#[cfg(unix)]
#[test]
fn rejects_symlink_above_immediate_parent() {
    let fx = Fixture::new();
    let real = fx.dir.path().join("real");
    fs::create_dir_all(real.join("nested")).unwrap();
    let link = fx.dir.path().join("link");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    let key = real.join("nested/override.json");
    write_file(&key, profile_json("alt", SECRET_B).as_bytes(), 0o600);
    assert!(load_tproxy_files(&fx.config, Some(&key), None).is_ok());
    let via_link = link.join("nested/override.json");
    assert!(load_tproxy_files(&fx.config, Some(&via_link), None).is_err());
}
