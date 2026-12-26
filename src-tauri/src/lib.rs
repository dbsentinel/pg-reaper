mod auth;
mod commands;
mod config;
mod db;
mod kill;
mod perf;
mod secrets;
mod slot_drop;
mod snapshot;
mod sql;
mod wal;

use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{Manager, WindowEvent};

use commands::AppState;

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .manage(AppState::new())
        .setup(|app| {
            let show_item = MenuItem::with_id(app, "show", "Abrir PG REAPER", true, None::<&str>)?;
            let quit_item = MenuItem::with_id(app, "quit", "Sair", true, None::<&str>)?;
            let menu = Menu::with_items(app, &[&show_item, &quit_item])?;

            let mut tray_builder = TrayIconBuilder::new()
                .menu(&menu)
                .tooltip("PG REAPER · DB Sentinel")
                .on_menu_event(|app, event| match event.id.as_ref() {
                    "show" => {
                        if let Some(win) = app.get_webview_window("main") {
                            let _ = win.show();
                            let _ = win.unminimize();
                            let _ = win.set_focus();
                        }
                    }
                    "quit" => {
                        app.exit(0);
                    }
                    _ => {}
                })
                .on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } = event
                    {
                        let app = tray.app_handle();
                        if let Some(win) = app.get_webview_window("main") {
                            let _ = win.show();
                            let _ = win.unminimize();
                            let _ = win.set_focus();
                        }
                    }
                });

            if let Some(icon) = app.default_window_icon() {
                tray_builder = tray_builder.icon(icon.clone());
            }
            let _tray = tray_builder.build(app)?;
            Ok(())
        })
        .on_window_event(|window, event| {
            // Minimiza para a bandeja do Windows ao clicar no X (sem abrir CMD!).
            if let WindowEvent::CloseRequested { api, .. } = event {
                let _ = window.hide();
                api.prevent_close();
            }
        })
        .invoke_handler(tauri::generate_handler![
            commands::get_session,
            commands::login,
            commands::logout,
            commands::get_config,
            commands::get_health,
            commands::get_snapshot,
            commands::get_query_text,
            commands::get_wal,
            commands::start_wal_probe,
            commands::get_wal_probe,
            commands::kill_session,
            commands::drop_replication_slot,
            commands::get_perf,
            commands::install_extension,
            commands::measure_table_bloat,
            commands::measure_index_bloat,
            commands::start_vacuum_job,
            commands::start_create_index_job,
            commands::get_perf_job,
            commands::list_perf_jobs,
            commands::drop_unused_index,
            commands::test_hypopg_custom,
            commands::get_settings_ui,
            commands::save_instance,
            commands::delete_instance,
            commands::save_auth_settings,
            commands::test_instance_connection,
        ])
        .run(tauri::generate_context!())
        .expect("erro ao iniciar PG REAPER");
}
