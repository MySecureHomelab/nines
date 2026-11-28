use std::env;

use actix_web::{
    App, HttpResponse, HttpServer,
    middleware::{Compress, DefaultHeaders},
    web,
    web::Data,
};
use sqlx::MySqlPool;
use tracing::info;
use tracing_subscriber::EnvFilter;

mod alerts;
mod apps;
mod auth;
mod channels;
mod checker;
mod crypto;
mod error;
mod incidents;
mod notify;
mod pages;
mod pages_alerting;
mod pages_incidents;
mod settings;
mod svg;
mod users;

#[actix_web::main]
async fn main() -> std::io::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .init();

    if let Err(e) = crypto::init() {
        eprintln!("fatal: {e}");
        std::process::exit(1);
    }

    let database_url = env::var("DATABASE_URL").expect("DATABASE_URL must be set");
    let pool = MySqlPool::connect(&database_url)
        .await
        .expect("cannot connect to database");

    // Migrations embarquées dans le binaire, jouées à chaque démarrage.
    sqlx::migrate!()
        .run(&pool)
        .await
        .expect("database migration failed");
    info!("Database migrated");

    users::seed_admin(&pool).await.expect("admin seed failed");
    info!(
        "Registration: {}",
        if users::register_allowed() {
            "open"
        } else {
            "closed"
        }
    );

    checker::spawn(pool.clone());
    notify::spawn_worker(pool.clone());

    let port: u16 = env::var("PORT")
        .ok()
        .and_then(|p| p.parse().ok())
        .unwrap_or(8080);
    let bind_addr = env::var("BIND_ADDR").unwrap_or_else(|_| "0.0.0.0".into());
    info!("Listening on {bind_addr}:{port}");

    let pool = Data::new(pool);
    let limiter = Data::new(auth::LoginLimiter::default());
    HttpServer::new(move || {
        App::new()
            .app_data(pool.clone())
            .app_data(limiter.clone())
            // Corps JSON invalide -> même format d'erreur que le reste de l'API.
            .app_data(
                web::JsonConfig::default()
                    .limit(64 * 1024)
                    .error_handler(|e, _| error::ApiError::BadRequest(e.to_string()).into()),
            )
            .app_data(
                web::PathConfig::default().error_handler(|_, _| error::ApiError::NotFound.into()),
            )
            .app_data(
                web::QueryConfig::default()
                    .error_handler(|e, _| error::ApiError::BadRequest(e.to_string()).into()),
            )
            .wrap(Compress::default())
            // CSP stricte : aucun script/style inline, rien de tiers.
            .wrap(
                DefaultHeaders::new()
                    .add((
                        "Content-Security-Policy",
                        "default-src 'self'; script-src 'self'; style-src 'self'; img-src 'self' data:; \
                         connect-src 'self'; frame-ancestors 'none'; form-action 'self'; base-uri 'none'",
                    ))
                    .add(("X-Content-Type-Options", "nosniff"))
                    .add(("Referrer-Policy", "same-origin"))
                    .add(("X-Frame-Options", "DENY")),
            )
            .app_data(web::FormConfig::default().limit(16 * 1024))
            .route("/", web::get().to(pages::public))
            .route("/health", web::get().to(health))
            .route("/assets/{file}", web::get().to(pages::asset))
            .route("/favicon.ico", web::get().to(|| async { HttpResponse::Found().insert_header(("Location", "/assets/logo.svg")).finish() }))
            .route("/login", web::get().to(pages::login_page))
            .route("/login", web::post().to(pages::login_submit))
            .route("/register", web::get().to(pages::register_page))
            .route("/register", web::post().to(pages::register_submit))
            .route("/logout", web::post().to(pages::logout))
            .route("/incidents", web::get().to(pages_incidents::public_history))
            .route("/incidents/{id}", web::get().to(pages_incidents::public_detail))
            .route("/account", web::get().to(pages::account))
            .route("/account/password", web::post().to(pages::account_password))
            .service(
                web::scope("/admin")
                    .route("", web::get().to(pages::overview))
                    .route("/apps", web::get().to(pages::apps_list))
                    .route("/apps/new", web::get().to(pages::app_new))
                    .route("/apps/new", web::post().to(pages::app_create))
                    .route("/apps/{id}", web::get().to(pages::app_detail))
                    .route("/apps/{id}/edit", web::get().to(pages::app_edit))
                    .route("/apps/{id}/edit", web::post().to(pages::app_update))
                    .route("/apps/{id}/toggle", web::post().to(pages::app_toggle))
                    .route("/apps/{id}/delete", web::post().to(pages::app_delete))
                    .route("/groups", web::get().to(pages::groups))
                    .route("/groups", web::post().to(pages::group_create))
                    .route("/groups/{id}/rename", web::post().to(pages::group_rename))
                    .route("/groups/{id}/delete", web::post().to(pages::group_delete))
                    .route("/settings", web::get().to(pages::settings_page))
                    .route("/settings", web::post().to(pages::settings_save))
                    .route("/alerts", web::get().to(pages_alerting::alerts))
                    .route("/alerts/{id}", web::get().to(pages_alerting::alert_detail))
                    .route("/alerts/{id}/ack", web::post().to(pages_alerting::alert_ack))
                    .route("/deliveries/{id}/retry", web::post().to(pages_alerting::delivery_retry))
                    .route("/channels", web::get().to(pages_alerting::channels))
                    .route("/channels/new", web::get().to(pages_alerting::channel_gallery))
                    .route("/channels/new/{kind}", web::get().to(pages_alerting::channel_new))
                    .route("/channels/new/{kind}", web::post().to(pages_alerting::channel_create))
                    .route("/channels/{id}", web::get().to(pages_alerting::channel_edit))
                    .route("/channels/{id}", web::post().to(pages_alerting::channel_update))
                    .route("/channels/{id}/test", web::post().to(pages_alerting::channel_test))
                    .route("/channels/{id}/delete", web::post().to(pages_alerting::channel_delete))
                    .route("/incidents", web::get().to(pages_incidents::list))
                    .route("/incidents/new", web::get().to(pages_incidents::new))
                    .route("/incidents/new", web::post().to(pages_incidents::create))
                    .route("/incidents/{id}", web::get().to(pages_incidents::detail))
                    .route("/incidents/{id}/steps", web::post().to(pages_incidents::post_step))
                    .route("/incidents/{id}/edit", web::post().to(pages_incidents::edit))
                    .route("/incidents/{id}/delete", web::post().to(pages_incidents::delete)),
            )
            .default_service(web::to(|| async {
                Err::<HttpResponse, _>(pages::PageError::from(error::ApiError::NotFound))
            }))
            .service(
                web::scope("/api")
                    .route("/auth/register", web::post().to(users::register))
                    .route("/auth/login", web::post().to(auth::login))
                    .route("/auth/logout", web::post().to(auth::logout))
                    .route("/auth/me", web::get().to(auth::me))
                    .route("/auth/password", web::put().to(auth::change_password))
                    .route("/groups", web::get().to(apps::list_groups))
                    .route("/groups", web::post().to(apps::create_group))
                    .route("/groups/{id}", web::patch().to(apps::update_group))
                    .route("/groups/{id}", web::delete().to(apps::delete_group))
                    .route("/apps", web::get().to(apps::list_apps))
                    .route("/apps", web::post().to(apps::create_app))
                    .route("/apps/{id}", web::get().to(apps::get_app))
                    .route("/apps/{id}", web::patch().to(apps::update_app))
                    .route("/apps/{id}", web::delete().to(apps::delete_app))
                    .route("/apps/{id}/checks", web::get().to(apps::list_checks))
                    .route("/notification-kinds", web::get().to(channels::api_kinds))
                    .route("/channels", web::get().to(channels::api_list))
                    .route("/channels", web::post().to(channels::api_create))
                    .route("/channels/{id}", web::get().to(channels::api_get))
                    .route("/channels/{id}", web::put().to(channels::api_update))
                    .route("/channels/{id}", web::delete().to(channels::api_delete))
                    .route("/channels/{id}/test", web::post().to(channels::api_test))
                    .route("/incidents", web::get().to(incidents::api_list))
                    .route("/incidents", web::post().to(incidents::api_create))
                    .route("/incidents/{id}", web::get().to(incidents::api_get))
                    .route("/incidents/{id}", web::patch().to(incidents::api_update))
                    .route("/incidents/{id}", web::delete().to(incidents::api_delete))
                    .route("/incidents/{id}/updates", web::post().to(incidents::api_step))
                    .route("/alerts", web::get().to(alerts::api_list))
                    .route("/alerts/{id}", web::get().to(alerts::api_get))
                    .route("/alerts/{id}/ack", web::post().to(alerts::api_ack))
                    .route("/deliveries", web::get().to(alerts::api_deliveries))
                    .route("/deliveries/{id}/retry", web::post().to(alerts::api_retry))
                    .route("/settings", web::get().to(settings::get_settings))
                    .route("/settings", web::put().to(settings::put_settings))
                    .default_service(web::to(|| async {
                        Err::<HttpResponse, _>(error::ApiError::NotFound)
                    })),
            )
    })
    .bind((&*bind_addr, port))?
    .run()
    .await
}

async fn health(pool: Data<MySqlPool>) -> HttpResponse {
    match sqlx::query("SELECT 1").execute(pool.get_ref()).await {
        Ok(_) => HttpResponse::Ok().json(serde_json::json!({ "status": "ok", "db": "ok" })),
        Err(_) => HttpResponse::ServiceUnavailable()
            .json(serde_json::json!({ "status": "degraded", "db": "down" })),
    }
}
