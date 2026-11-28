use std::env;

use actix_web::{
    App, HttpResponse, HttpServer,
    middleware::{Compress, DefaultHeaders, from_fn},
    web,
    web::Data,
};
use sqlx::MySqlPool;
use tracing::info;
use tracing_subscriber::EnvFilter;

mod alerts;
mod apps;
mod audit;
mod auth;
mod channels;
mod checker;
mod crypto;
mod discovery;
mod error;
mod i18n;
mod inbound;
mod incidents;
mod maintenance;
mod monitors;
mod notify;
mod oidc;
mod oncall;
mod ops;
mod pages;
mod pages_alerting;
mod pages_incidents;
mod pages_platform;
mod probes;
mod settings;
mod status_pages;
mod subscribers;
mod svg;
mod tokens;
mod totp;
mod users;

#[actix_web::main]
async fn main() -> std::io::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .init();

    // Mode sonde : exécute les checks d'un serveur distant, sans base ni SECRET_KEY.
    if env::args().nth(1).as_deref() == Some("probe") {
        return probes::run_probe().await;
    }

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
    subscribers::spawn_worker(pool.clone());
    if let Err(e) = ops::housekeeping(&pool).await {
        tracing::error!("initial housekeeping failed: {e}");
    }
    ops::spawn_housekeeping(pool.clone());

    let port: u16 = env::var("PORT")
        .ok()
        .and_then(|p| p.parse().ok())
        .unwrap_or(8080);
    let bind_addr = env::var("BIND_ADDR").unwrap_or_else(|_| "0.0.0.0".into());
    info!("Listening on {bind_addr}:{port}");

    let pool = Data::new(pool);
    let limiter = Data::new(auth::LoginLimiter::default());
    let sub_limiter = Data::new(subscribers::SubscribeLimiter::default());
    HttpServer::new(move || {
        App::new()
            .app_data(pool.clone())
            .app_data(limiter.clone())
            .app_data(sub_limiter.clone())
            // Corps JSON invalide -> même format d'erreur que le reste de l'API.
            .app_data(
                web::JsonConfig::default()
                    .limit(20 * 1024 * 1024)
                    .error_handler(|e, _| error::ApiError::BadRequest(e.to_string()).into()),
            )
            .app_data(
                web::PathConfig::default().error_handler(|_, _| error::ApiError::NotFound.into()),
            )
            .app_data(
                web::QueryConfig::default()
                    .error_handler(|e, _| error::ApiError::BadRequest(e.to_string()).into()),
            )
            .wrap(from_fn(audit::middleware))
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
            .route("/", web::get().to(status_pages::status))
            .route("/incidents.atom", web::get().to(status_pages::atom))
            .route("/embed", web::get().to(status_pages::embed))
            .route("/subscribe", web::get().to(subscribers::form_default))
            .route("/subscribe", web::post().to(subscribers::submit_default))
            .route("/subscribe/confirm/{id}/{sig}", web::get().to(subscribers::confirm))
            .route("/unsubscribe/{id}/{sig}", web::get().to(subscribers::unsubscribe_page))
            .route("/unsubscribe/{id}/{sig}", web::post().to(subscribers::unsubscribe))
            .route("/s/{slug}/subscribe", web::get().to(subscribers::form_slug))
            .route("/s/{slug}/subscribe", web::post().to(subscribers::submit_slug))
            .route("/s/{slug}", web::get().to(status_pages::status_slug))
            .route("/s/{slug}/incidents", web::get().to(status_pages::history_slug))
            .route("/s/{slug}/incidents.atom", web::get().to(status_pages::atom_slug))
            .route("/s/{slug}/incidents/{id}", web::get().to(status_pages::incident_slug))
            .route("/s/{slug}/embed", web::get().to(status_pages::embed_slug))
            .route("/badge/{id}/{kind}", web::get().to(status_pages::badge_svg))
            .route("/page-assets/{id}/logo", web::get().to(status_pages::logo))
            .route("/page-assets/{id}/theme.css", web::get().to(status_pages::theme))
            .route("/metrics", web::get().to(ops::metrics))
            .route("/auth/oidc", web::get().to(oidc::start))
            .route("/auth/oidc/callback", web::get().to(oidc::callback))
            .route("/login/2fa", web::post().to(pages::login_totp))
            .route("/health", web::get().to(health))
            .route("/push/{token}", web::get().to(apps::push))
            .route("/push/{token}", web::post().to(apps::push))
            .route("/hooks/{token}", web::post().to(inbound::receive))
            .route("/assets/{file}", web::get().to(pages::asset))
            .route("/favicon.ico", web::get().to(|| async { HttpResponse::Found().insert_header(("Location", "/assets/logo.svg")).finish() }))
            .route("/login", web::get().to(pages::login_page))
            .route("/login", web::post().to(pages::login_submit))
            .route("/register", web::get().to(pages::register_page))
            .route("/register", web::post().to(pages::register_submit))
            .route("/logout", web::post().to(pages::logout))
            .route("/incidents", web::get().to(status_pages::history))
            .route("/incidents/{id}", web::get().to(status_pages::incident))
            .route("/account", web::get().to(pages_platform::account))
            .route("/account/password", web::post().to(pages_platform::account_password))
            .route("/account/tokens", web::post().to(pages_platform::token_create))
            .route("/account/tokens/{id}/delete", web::post().to(pages_platform::token_delete))
            .route("/account/2fa/start", web::post().to(pages_platform::totp_start))
            .route("/account/2fa/confirm", web::post().to(pages_platform::totp_confirm))
            .route("/account/2fa/disable", web::post().to(pages_platform::totp_disable))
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
                    .route("/apps/{id}/check", web::post().to(pages::app_check_now))
                    .route("/apps/test", web::post().to(pages::app_test))
                    .route("/apps/{id}/delete", web::post().to(pages::app_delete))
                    .route("/groups", web::get().to(pages::groups))
                    .route("/groups", web::post().to(pages::group_create))
                    .route("/groups/{id}/rename", web::post().to(pages::group_rename))
                    .route("/groups/{id}/delete", web::post().to(pages::group_delete))
                    .route("/settings", web::get().to(pages_platform::settings_page))
                    .route("/settings", web::post().to(pages_platform::settings_save))
                    .route("/reorder/{what}", web::post().to(pages_platform::reorder))
                    .route("/groups/{id}/collapse", web::post().to(pages_platform::group_collapse))
                    .route("/users", web::get().to(pages_platform::users_list))
                    .route("/users", web::post().to(pages_platform::user_create))
                    .route("/users/{id}/role", web::post().to(pages_platform::user_role))
                    .route("/users/{id}/reset-2fa", web::post().to(pages_platform::user_reset_2fa))
                    .route("/users/{id}/delete", web::post().to(pages_platform::user_delete))
                    .route("/audit", web::get().to(pages_platform::audit))
                    .route("/maintenance", web::get().to(pages_platform::maintenances))
                    .route("/maintenance/new", web::get().to(pages_platform::maintenance_new))
                    .route("/maintenance/new", web::post().to(pages_platform::maintenance_create))
                    .route("/maintenance/{id}", web::get().to(pages_platform::maintenance_edit))
                    .route("/maintenance/{id}", web::post().to(pages_platform::maintenance_update))
                    .route("/maintenance/{id}/end", web::post().to(pages_platform::maintenance_end))
                    .route("/maintenance/{id}/delete", web::post().to(pages_platform::maintenance_delete))
                    .route("/oncall", web::get().to(pages_platform::oncall_list))
                    .route("/oncall", web::post().to(pages_platform::oncall_create))
                    .route("/oncall/{id}", web::post().to(pages_platform::oncall_update))
                    .route("/oncall/{id}/delete", web::post().to(pages_platform::oncall_delete))
                    .route("/reports", web::get().to(pages_platform::reports))
                    .route("/backup", web::get().to(pages_platform::backup))
                    .route("/backup/download", web::get().to(pages_platform::backup_download))
                    .route("/backup/import", web::post().to(pages_platform::backup_import))
                    .route("/status-pages", web::get().to(status_pages::admin_list))
                    .route("/status-pages/new", web::get().to(status_pages::admin_new))
                    .route("/status-pages/new", web::post().to(status_pages::admin_create))
                    .route("/status-pages/{id}", web::get().to(status_pages::admin_edit))
                    .route("/status-pages/{id}", web::post().to(status_pages::admin_update))
                    .route("/status-pages/{id}/subscribers", web::get().to(subscribers::admin_page))
                    .route("/integrations", web::get().to(inbound::admin_page))
                    .route("/probes", web::get().to(probes::admin_page))
                    .route("/probes", web::post().to(probes::admin_create))
                    .route("/probes/{id}/delete", web::post().to(probes::admin_delete))
                    .route("/integrations", web::post().to(inbound::admin_create))
                    .route("/integrations/{id}/delete", web::post().to(inbound::admin_delete))
                    .route("/status-pages/{id}/subscribers/{sid}/delete", web::post().to(subscribers::admin_delete))
                    .route("/status-pages/{id}/default", web::post().to(status_pages::admin_default))
                    .route("/status-pages/{id}/delete", web::post().to(status_pages::admin_delete))
                    .route("/status-pages/{id}/logo", web::post().to(status_pages::admin_logo))
                    .route("/status-pages/{id}/logo/delete", web::post().to(status_pages::admin_logo_delete))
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
                    .route("/apps/{id}/check", web::post().to(apps::check_app))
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
                    .route("/public/status", web::get().to(status_pages::public_json))
                    .route("/users", web::get().to(users::api_list))
                    .route("/users", web::post().to(users::api_create))
                    .route("/users/{id}", web::patch().to(users::api_set_role))
                    .route("/users/{id}", web::delete().to(users::api_delete))
                    .route("/tokens", web::get().to(tokens::api_list))
                    .route("/tokens", web::post().to(tokens::api_create))
                    .route("/tokens/{id}", web::delete().to(tokens::api_delete))
                    .route("/audit", web::get().to(audit::api_list))
                    .route("/maintenances", web::get().to(maintenance::api_list))
                    .route("/maintenances", web::post().to(maintenance::api_create))
                    .route("/maintenances/{id}", web::get().to(maintenance::api_get))
                    .route("/maintenances/{id}", web::put().to(maintenance::api_update))
                    .route("/maintenances/{id}", web::delete().to(maintenance::api_delete))
                    .route("/oncall", web::get().to(oncall::api_list))
                    .route("/oncall", web::post().to(oncall::api_create))
                    .route("/oncall/{id}", web::put().to(oncall::api_update))
                    .route("/oncall/{id}", web::delete().to(oncall::api_delete))
                    .route("/reports/sla", web::get().to(ops::api_report))
                    .route("/backup", web::get().to(ops::api_export))
                    .route("/backup", web::post().to(ops::api_import))
                    .route("/settings", web::get().to(settings::get_settings))
                    .route("/settings", web::put().to(settings::put_settings))
                    .route("/subscribers", web::get().to(subscribers::api_list))
                    .route("/inbound-hooks", web::get().to(inbound::api_list))
                    .route("/probe/jobs", web::get().to(probes::jobs))
                    .route("/probe/results", web::post().to(probes::results))
                    .route("/probes", web::get().to(probes::api_list))
                    .route("/probes", web::post().to(probes::api_create))
                    .route("/probes/{id}", web::delete().to(probes::api_delete))
                    .route("/inbound-hooks", web::post().to(inbound::api_create))
                    .route("/inbound-hooks/{id}", web::delete().to(inbound::api_delete))
                    .route("/subscribers/{id}", web::delete().to(subscribers::api_delete))
                    .route("/sync", web::post().to(discovery::api_sync))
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
