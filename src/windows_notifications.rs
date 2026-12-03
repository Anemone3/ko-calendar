//! Desktop identity and native toast delivery. A successful Show call alone is not delivery proof.
use crate::{
    app::DATA_DIR,
    notification_diagnostics::{APP_DISABLED, BANNERS_DISABLED, USER_DISABLED, at_stage, record},
    platform::NativeEvent,
};
use kokonut_calendar::model::Reminder;
use kokonut_calendar::sound_settings::SoundKind;
use std::{
    collections::VecDeque,
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::sync::mpsc::UnboundedSender;
use windows::{
    Data::Xml::Dom::XmlDocument,
    Foundation::TypedEventHandler,
    UI::Notifications::{
        NotificationSetting, ToastDismissalReason, ToastDismissedEventArgs, ToastFailedEventArgs,
        ToastNotification, ToastNotificationManager,
    },
    Win32::{
        Storage::EnhancedStorage::PKEY_AppUserModel_ID,
        System::{
            Com::{
                CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, COINIT_MULTITHREADED,
                CoCreateInstance, CoInitializeEx, CoUninitialize, IPersistFile,
                StructuredStorage::{PROPVARIANT, PVCHF_DEFAULT, PropVariantChangeType},
            },
            Variant::VT_LPWSTR,
        },
        UI::Shell::{
            IShellLinkW, PropertiesSystem::IPropertyStore, SetCurrentProcessExplicitAppUserModelID,
            ShellLink,
        },
    },
    core::{HSTRING, Interface, PCWSTR, w},
};

// Keep the existing internal identity so Windows notification preferences survive upgrades.
pub const APP_ID: &str = "Kokonut.Calendar";
// Retain event handlers for notifications still in Action Center; cap memory independently of history.
static ACTIVE: Mutex<VecDeque<ToastNotification>> = Mutex::new(VecDeque::new());

struct Apartment;
impl Apartment {
    fn new(sta: bool) -> windows::core::Result<Self> {
        // Every call is on a fresh worker thread. Balance every successful initialization.
        unsafe {
            CoInitializeEx(
                None,
                if sta {
                    COINIT_APARTMENTTHREADED
                } else {
                    COINIT_MULTITHREADED
                },
            )
            .ok()?;
        }
        Ok(Self)
    }
}
impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe {
            CoUninitialize();
        }
    }
}

pub fn register(directory: &Path) -> Result<(), String> {
    // Give the process, shortcut, toast notifier and registry the same explicit identity.
    unsafe {
        at_stage(
            SetCurrentProcessExplicitAppUserModelID(w!("Kokonut.Calendar")),
            "Asignar la identidad de avisos al proceso",
        )?;
    }
    let ico = directory.join("kokonut.ico");
    let png = directory.join("kokonut.png");
    at_stage(
        std::fs::write(&ico, include_bytes!("../assets/kokonut.ico")),
        "Guardar el icono del acceso directo",
    )?;
    at_stage(
        std::fs::write(&png, include_bytes!("../assets/kokonut.png")),
        "Guardar el icono del remitente",
    )?;
    let executable = at_stage(
        std::env::current_exe(),
        "Localizar el ejecutable de ko-calendar",
    )?;
    let key = at_stage(
        windows_registry::CURRENT_USER.create(r"Software\Classes\AppUserModelId\Kokonut.Calendar"),
        "Abrir el registro de identidad de avisos",
    )?;
    at_stage(
        key.set_string("DisplayName", kokonut_calendar::APP_NAME),
        "Registrar el nombre del remitente",
    )?;
    at_stage(
        key.set_string("IconUri", png.to_string_lossy()),
        "Registrar el icono del remitente",
    )?;
    at_stage(
        key.set_string("ExecutablePath", executable.to_string_lossy()),
        "Registrar el ejecutable del remitente",
    )?;
    let programs = std::env::var_os("APPDATA")
        .map(std::path::PathBuf::from)
        .ok_or("No se encontró el menú Inicio del usuario.")?
        .join("Microsoft/Windows/Start Menu/Programs");
    at_stage(
        std::fs::create_dir_all(&programs),
        "Abrir la carpeta del menú Inicio",
    )?;
    let shortcut = programs.join("ko-calendar.lnk");
    let result = std::thread::spawn(move || -> Result<(), String> {
        let _apartment = Apartment::new(true).map_err(|e| e.to_string())?;
        let target = HSTRING::from(executable.as_os_str());
        let path = HSTRING::from(shortcut.as_os_str());
        let icon = HSTRING::from(ico.as_os_str());
        unsafe {
            let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)
                .map_err(|e| e.to_string())?;
            link.SetPath(PCWSTR(target.as_ptr()))
                .map_err(|e| e.to_string())?;
            link.SetDescription(w!("Calendario y recordatorios de ko-calendar"))
                .map_err(|e| e.to_string())?;
            link.SetIconLocation(PCWSTR(icon.as_ptr()), 0)
                .map_err(|e| e.to_string())?;
            let properties: IPropertyStore = link.cast().map_err(|e| e.to_string())?;
            let source = PROPVARIANT::from(APP_ID);
            let mut id = PROPVARIANT::default();
            PropVariantChangeType(&mut id, &source, PVCHF_DEFAULT, VT_LPWSTR)
                .map_err(|e| e.to_string())?;
            properties
                .SetValue(&PKEY_AppUserModel_ID, &id)
                .map_err(|e| e.to_string())?;
            properties.Commit().map_err(|e| e.to_string())?;
            let file: IPersistFile = link.cast().map_err(|e| e.to_string())?;
            file.Save(PCWSTR(path.as_ptr()), true)
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    })
    .join()
    .map_err(|_| "No se pudo registrar el acceso directo de ko-calendar.".to_string())?;
    at_stage(result, "Registrar el acceso directo de Inicio")?;
    let legacy_shortcut = programs.join("Kokonut Calendar.lnk");
    if legacy_shortcut.exists() {
        at_stage(
            std::fs::remove_file(legacy_shortcut),
            "Retirar el acceso directo antiguo",
        )?;
    }
    Ok(())
}

fn availability(setting: NotificationSetting) -> Result<(), String> {
    let error = match setting {
        NotificationSetting::Enabled => return Ok(()),
        NotificationSetting::DisabledForApplication => APP_DISABLED,
        NotificationSetting::DisabledForUser => USER_DISABLED,
        NotificationSetting::DisabledByGroupPolicy => {
            "Una directiva del sistema bloquea las notificaciones."
        }
        NotificationSetting::DisabledByManifest => {
            "Windows no reconoce correctamente el registro de notificaciones de ko-calendar."
        }
        _ => "Windows no permite mostrar esta notificación.",
    };
    Err(error.into())
}

fn banners_enabled() -> Result<(), String> {
    if let Ok(settings) = windows_registry::CURRENT_USER.open(
        "Software\\Microsoft\\Windows\\CurrentVersion\\Notifications\\Settings\\Kokonut.Calendar",
    ) && settings.get_u32("ShowBanner").ok() == Some(0)
    {
        return Err(BANNERS_DISABLED.into());
    }
    Ok(())
}

pub fn check_permission() -> Result<(), String> {
    std::thread::spawn(|| {
        let _apartment = at_stage(
            Apartment::new(false),
            "Inicializar la comprobación de avisos",
        )?;
        let notifier = at_stage(
            ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(APP_ID)),
            "Crear el emisor de avisos al comprobar el permiso",
        )?;
        availability(at_stage(
            notifier.Setting(),
            "Consultar el permiso de avisos",
        )?)?;
        banners_enabled()
    })
    .join()
    .map_err(|_| "No se pudo comprobar el permiso de notificaciones.".to_string())?
}

fn status(sender: &UnboundedSender<NativeEvent>, result: Result<String, String>) {
    // No meeting titles or message content in diagnostics.
    if let Some(directory) = DATA_DIR.get() {
        record(directory, &result);
    }
    let _ = sender.send(NativeEvent::NotificationResult(result));
}

pub fn notify(reminders: Vec<Reminder>, sender: UnboundedSender<NativeEvent>, kind: SoundKind) {
    std::thread::spawn(move || {
        let result = show(reminders, &sender, kind);
        if let Err(error) = result {
            status(&sender, Err(error));
        }
    });
}

fn show(
    reminders: Vec<Reminder>,
    sender: &UnboundedSender<NativeEvent>,
    kind: SoundKind,
) -> Result<(), String> {
    let _apartment = at_stage(Apartment::new(false), "Inicializar el envío del aviso")?;
    let Some(first) = reminders.first() else {
        return Ok(());
    };
    let app_id = HSTRING::from(APP_ID);
    let notifier = at_stage(
        ToastNotificationManager::CreateToastNotifierWithId(&app_id),
        "Crear el emisor al enviar el aviso",
    )?;
    availability(at_stage(
        notifier.Setting(),
        "Consultar el permiso antes de enviar",
    )?)?;
    banners_enabled()?;
    let multiple = reminders.len() > 1;
    let title = if multiple {
        format!("{} recordatorios pendientes", reminders.len())
    } else {
        first.title.clone()
    };
    let body = if multiple {
        reminders
            .iter()
            .map(|r| r.title.as_str())
            .collect::<Vec<_>>()
            .join(" · ")
    } else {
        first.body.clone()
    };
    // Kokonut plays the sound belonging to this notification after delivery is confirmed.
    // Disable the Windows chime to avoid two audio tracks for the same banner.
    let xml = format!(
        "<toast><visual><binding template=\"ToastGeneric\"><text>{}</text><text>{}</text></binding></visual><audio silent=\"true\"/></toast>",
        escape(&title),
        escape(&body)
    );
    let document = at_stage(XmlDocument::new(), "Crear el documento XML del aviso")?;
    at_stage(
        document.LoadXml(&HSTRING::from(xml)),
        "Cargar el XML del aviso",
    )?;
    let toast = at_stage(
        ToastNotification::CreateToastNotification(&document),
        "Crear el aviso",
    )?;
    let tag = HSTRING::from(format!("{:x}", first.id));
    toast.SetTag(&tag).map_err(|e| e.to_string())?;
    let group = HSTRING::from(match kind {
        SoundKind::Notification => "kokonut",
        SoundKind::Advance => "advance",
    });
    toast.SetGroup(&group).map_err(|e| e.to_string())?;
    toast.SetSuppressPopup(false).map_err(|e| e.to_string())?;
    let event_id = if multiple {
        None
    } else {
        first.event_id.clone()
    };
    let acknowledged = Arc::new(AtomicBool::new(false));
    let acknowledged_by_user = acknowledged.clone();
    let tx = sender.clone();
    toast
        .Activated(&TypedEventHandler::new(
            move |_, _: windows::core::Ref<'_, windows::core::IInspectable>| {
                acknowledged_by_user.store(true, Ordering::SeqCst);
                status(&tx, Ok("Notificación abierta por el usuario".into()));
                let _ = tx.send(NativeEvent::Event(event_id.clone()));
                Ok(())
            },
        ))
        .map_err(|e| e.to_string())?;
    let failed = Arc::new(AtomicBool::new(false));
    let failure_flag = failed.clone();
    let tx = sender.clone();
    toast
        .Failed(&TypedEventHandler::new(
            move |_, args: windows::core::Ref<'_, ToastFailedEventArgs>| {
                failure_flag.store(true, Ordering::SeqCst);
                let code = args
                    .as_ref()
                    .and_then(|a| a.ErrorCode().ok())
                    .map(|c| format!("0x{:08X}", c.0 as u32))
                    .unwrap_or_else(|| "desconocido".into());
                status(
                    &tx,
                    Err(format!("Windows rechazó la notificación ({code}).")),
                );
                Ok(())
            },
        ))
        .map_err(|e| e.to_string())?;
    let tx = sender.clone();
    toast
        .Dismissed(&TypedEventHandler::new(
            move |_, args: windows::core::Ref<'_, ToastDismissedEventArgs>| {
                if args.as_ref().and_then(|a| a.Reason().ok())
                    == Some(ToastDismissalReason::TimedOut)
                {
                    status(
                        &tx,
                        Ok("Windows informó el cierre del aviso por tiempo".into()),
                    );
                }
                Ok(())
            },
        ))
        .map_err(|e| e.to_string())?;
    at_stage(notifier.Show(&toast), "Enviar el aviso a Windows")?;
    let mut active = ACTIVE.lock().map_err(|e| e.to_string())?;
    active.push_back(toast);
    while active.len() > 32 {
        active.pop_front();
    }
    drop(active);
    // Check this exact toast in our own history, rather than treating Show(Ok) as success.
    let mut stored = false;
    for _ in 0..10 {
        std::thread::sleep(Duration::from_millis(100));
        if failed.load(Ordering::SeqCst) {
            return Ok(());
        }
        if acknowledged.load(Ordering::SeqCst) {
            let _ = sender.send(NativeEvent::NotificationSound(kind));
            return Ok(());
        }
        let history = at_stage(
            ToastNotificationManager::History(),
            "Abrir el historial de avisos de Windows",
        )?;
        let history = at_stage(
            history.GetHistoryWithId(&app_id),
            "Consultar el historial de avisos de ko-calendar",
        )?;
        for index in 0..at_stage(history.Size(), "Leer el historial de avisos")? {
            if let Ok(item) = history.GetAt(index)
                && item.Tag().ok().as_ref() == Some(&tag)
                && item.Group().ok().as_ref() == Some(&group)
            {
                stored = true;
                break;
            }
        }
        if stored {
            let _ = sender.send(NativeEvent::NotificationSound(kind));
            break;
        }
    }
    if !failed.load(Ordering::SeqCst) {
        if stored {
            status(
                sender,
                Ok("Notificación confirmada en el centro de notificaciones de Windows".into()),
            );
        } else {
            return Err(
                "Windows aceptó el envío, pero no confirmó el aviso en su historial.".into(),
            );
        }
    }
    Ok(())
}

fn escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn event_text_cannot_inject_toast_markup() {
        assert_eq!(escape("<hello> & \"'"), "&lt;hello&gt; &amp; &quot;&apos;");
    }
    #[test]
    fn disabled_notifications_are_not_reported_as_delivered() {
        assert!(availability(NotificationSetting::Enabled).is_ok());
        for setting in [
            NotificationSetting::DisabledForApplication,
            NotificationSetting::DisabledForUser,
            NotificationSetting::DisabledByGroupPolicy,
            NotificationSetting::DisabledByManifest,
        ] {
            assert!(availability(setting).is_err());
        }
    }
}
