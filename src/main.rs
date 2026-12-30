use std::sync::Arc;

use kp_provider::app::{build_app, give_key, photo_client, AppState, DEADLINE, FIT_JOBS, PHOTO_SOURCE};
use kp_provider::auth::Auth;
use kp_provider::config::{data_dir_warning, Config, PERMISSIONS_HINT};
use kp_provider::face::{self, FaceFinder};
use kp_provider::journal::Journal;
use kp_provider::kp::cache::DiskCache;
use kp_provider::kp::client::KpClient;
use kp_provider::poster::PosterCheck;
use kp_provider::settings::{startup_warnings, SettingsStore};
use kp_provider::substitutes::SubstituteStore;
use kp_provider::tmdb::TmdbClient;

#[tokio::main]
async fn main() {
    let mut cfg = Config::from_env(|k| std::env::var(k).ok());
    let port = cfg.port;

    if let Err(e) = std::fs::create_dir_all(&cfg.data_dir) {
        eprintln!("Не удалось создать папку данных {}: {e}. {PERMISSIONS_HINT}", cfg.data_dir.display());
        std::process::exit(1);
    }
    let cache = match DiskCache::new(cfg.data_dir.join("cache")) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("Не удалось создать папку кэша в {}: {e}. {}", cfg.data_dir.display(), PERMISSIONS_HINT);
            std::process::exit(1);
        }
    };
    // папка создана, но писать в неё может быть нельзя: работаем дальше, громко предупредив (в обзоре — первой строкой)
    cfg.data_dir_warning = data_dir_warning(&cfg.data_dir);
    // перезапуск всегда спрашивает Кинопоиск заново: отметки «такого номера нет» прошлого запуска не переживают
    cache.forget_missing();
    if let Err(e) = std::fs::create_dir_all(cfg.data_dir.join("img")) {
        eprintln!("Не удалось создать папку картинок в {}: {e}. {PERMISSIONS_HINT}", cfg.data_dir.display());
        std::process::exit(1);
    }
    let (settings, warning) = SettingsStore::open(Some(cfg.data_dir.join("settings.json")));
    if let Some(warning) = warning {
        eprintln!("Предупреждение: {warning}");
    }
    let settings = Arc::new(settings);
    let effective = settings.effective(&cfg);
    let warnings = startup_warnings(&cfg, &effective);
    for warning in &warnings {
        eprintln!("Предупреждение: {warning}");
    }
    let kp = Arc::new(KpClient::new(&cfg.kp_base, cfg.api_key.clone(), cache));
    give_key(&kp, &settings, &cfg);
    // фото людей из TMDB — только с ключом TMDB; свой кэш в папке `tmdb`. Папка не создаётся — фото с Кинопоиска
    let tmdb = cfg.tmdb_key.clone().and_then(|key| match DiskCache::new(cfg.data_dir.join("tmdb")) {
        Ok(cache) => {
            // ответы прежней проверки обложек («не JPEG — заглушка») больше не читаются
            cache.forget_prefix("poster-ok-");
            Some(Arc::new(TmdbClient::new(&cfg.tmdb_base, &cfg.wikidata_url, key, cache)))
        }
        Err(e) => {
            eprintln!("Предупреждение: не удалось создать папку кэша TMDB в {}: {e}; фото людей берутся с Кинопоиска", cfg.data_dir.display());
            None
        }
    });
    // поиск лиц на фото актёров: вшитая модель и свой кэш в папке `faces`; не вышло — фото без обрезки по лицу
    let faces = match (face::model(), DiskCache::new(cfg.data_dir.join("faces"))) {
        (Some(_), Ok(cache)) => Some(Arc::new(FaceFinder::new(cache, Arc::new(face::seeta)))),
        (None, _) => {
            eprintln!("Предупреждение: модель поиска лиц не разобралась; фото актёров — без обрезки по лицу");
            None
        }
        (_, Err(e)) => {
            eprintln!("Предупреждение: не удалось создать папку кэша лиц в {}: {e}; фото актёров — без обрезки по лицу", cfg.data_dir.display());
            None
        }
    };
    let journal = Arc::new(Journal::open(Some(cfg.data_dir.join("journal.jsonl"))));
    let auth = match Auth::new(settings.clone(), cfg.ui_login.clone()) {
        Ok(a) => Arc::new(a.with_data_dir(cfg.data_dir.clone())),
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1);
        }
    };
    // файл сброса, оставленный до запуска, обрабатывается сразу: предупреждение ниже уже видит результат
    auth.reset_if_requested();
    if let Some(warning) = auth.default_login_warning() {
        eprintln!("Предупреждение: {warning}");
    }
    // «Подмены» лежат рядом с журналом; «Очистить кэш» их не трогает
    let substitutes = Arc::new(SubstituteStore::open(Some(cfg.data_dir.join(kp_provider::substitutes::FILE))));
    let app = build_app(AppState { cfg: Arc::new(cfg), kp, journal, deadline: DEADLINE,
        photo_client: photo_client(),
        photo_source: PHOTO_SOURCE.to_string(),
        fit_slots: Arc::new(tokio::sync::Semaphore::new(FIT_JOBS)),
        settings,
        auth,
        startup_warnings: Arc::new(warnings),
        tmdb,
        faces,
        substitutes,
        posters: Arc::new(PosterCheck::default()),
    });

    let listener = match tokio::net::TcpListener::bind(("0.0.0.0", port)).await {
        Ok(l) => l,
        Err(e) => {
            eprintln!("Не удалось занять порт {port}: {e}");
            std::process::exit(1);
        }
    };
    println!("kp-provider {} слушает порт {port}", env!("CARGO_PKG_VERSION"));

    if let Err(e) = axum::serve(listener, app.into_make_service_with_connect_info::<std::net::SocketAddr>())
        .with_graceful_shutdown(shutdown_signal())
        .await
    {
        eprintln!("Ошибка сервера: {e}");
        std::process::exit(1);
    }
    println!("Остановлено");
}

/// Ждёт Ctrl+C (а на Unix ещё и SIGTERM).
async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let term = async {
        if let Ok(mut s) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            s.recv().await;
        }
    };
    #[cfg(not(unix))]
    let term = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {},
        _ = term => {},
    }
}
