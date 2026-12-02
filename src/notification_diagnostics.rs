#[cfg(any(target_os = "windows", test))]
use std::path::Path;

pub const APP_DISABLED: &str = "Windows tiene desactivadas las notificaciones de ko-calendar.";
pub const USER_DISABLED: &str =
    "Las notificaciones de Windows están desactivadas para este usuario.";
pub const BANNERS_DISABLED: &str = "Los banners de ko-calendar están desactivados en Windows.";

pub fn can_open_settings(error: &str) -> bool {
    [APP_DISABLED, USER_DISABLED, BANNERS_DISABLED].contains(&error)
}

#[cfg(any(target_os = "windows", test))]
pub fn at_stage<T>(result: Result<T, impl std::fmt::Display>, stage: &str) -> Result<T, String> {
    result.map_err(|error| format!("{stage}: {error}"))
}

#[cfg(any(target_os = "windows", test))]
pub fn record(directory: &Path, result: &Result<String, String>) {
    let data = serde_json::json!({"at": chrono::Local::now().to_rfc3339(), "result": result});
    if let Err(error) = std::fs::write(
        directory.join("notification-diagnostic.json"),
        serde_json::to_vec_pretty(&data).unwrap_or_default(),
    ) {
        tracing::warn!(%error, "No se pudo guardar el diagnóstico del aviso");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_are_only_suggested_for_a_confirmed_user_setting() {
        for error in [APP_DISABLED, USER_DISABLED, BANNERS_DISABLED] {
            assert!(can_open_settings(error));
        }
        for error in [
            "No se ha encontrado el elemento. (0x80070490)",
            "Una directiva del sistema bloquea las notificaciones.",
            "Windows no reconoce correctamente el registro de notificaciones de ko-calendar.",
        ] {
            assert!(!can_open_settings(error));
        }
    }

    #[test]
    fn diagnostic_stores_preflight_failure() {
        let dir = std::env::temp_dir().join(format!(
            "ko-calendar-notification-diagnostics-{}",
            std::process::id(),
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("notification-diagnostic.json");
        let error = "Consultar el permiso de avisos: 0x80070490".to_string();
        record(&dir, &Err(error.clone()));
        let body = std::fs::read_to_string(&path).unwrap();
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(dir).unwrap();
        let data: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(data["result"]["Err"], error);
        assert!(data["at"].as_str().is_some());
    }

    #[test]
    fn error_reports_the_stage_and_keeps_the_original_code() {
        let error = at_stage(
            Err::<(), _>("No se ha encontrado el elemento. (0x80070490)"),
            "Crear el emisor de avisos al comprobar el permiso",
        )
        .unwrap_err();
        assert!(error.starts_with("Crear el emisor de avisos al comprobar el permiso:"));
        assert!(error.ends_with("(0x80070490)"));
        assert!(!can_open_settings(&error));
    }
}
