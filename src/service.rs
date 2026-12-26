//! Windows service: registration, removal, firewall rules and the service
//! entry point called by the Service Control Manager.

use std::ffi::OsString;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::sync::Notify;
use windows_service::service::{
    ServiceAccess, ServiceAction, ServiceActionType, ServiceControl, ServiceControlAccept,
    ServiceDependency, ServiceErrorControl, ServiceExitCode, ServiceFailureActions,
    ServiceFailureResetPeriod, ServiceInfo, ServiceStartType, ServiceState, ServiceStatus, ServiceType,
};
use windows_service::service_control_handler::{self, ServiceControlHandlerResult};
use windows_service::service_manager::{ServiceManager, ServiceManagerAccess};
use windows_service::{define_windows_service, service_dispatcher};

use crate::server;

pub const SERVICE_NAME: &str = "fserver";
const DISPLAY_NAME: &str = "FServer";
const FIREWALL_RULE_HTTP: &str = "FServer HTTP";
const FIREWALL_RULE_MDNS: &str = "FServer mDNS";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

// Texts printed to the console. The web interface keeps its own texts in
// web/strings.<language>.js; these are the only ones on the Rust side.

const TEXT_SERVICE_DESCRIPTION: &str = "Home file server: access to files from a browser in the home network.";
const TEXT_INSTALLED: &str = "The service is installed and running. It will start together with Windows.";
const TEXT_UNINSTALLED: &str =
    "The service and the firewall rules are removed. The files and the database are untouched.";
const TEXT_NEED_ADMIN: &str = "Administrator rights are needed: confirm the Windows prompt.";
const TEXT_ELEVATION_REFUSED: &str = "Administrator rights were not given, nothing was changed.";
const TEXT_FAILED: &str = "It did not work. Details are in the file";
const TEXT_LAST_LOG: &str = "Last lines of the log:";
pub const TEXT_HELP: &str = "\
fserver: home file server

  fserver install     register the Windows service (autostart) and the firewall rules
  fserver uninstall   remove the service and the firewall rules
  fserver run         run in this window for debugging (Ctrl+C stops it)";

pub fn text_running(port_suffix: &str) -> String {
    format!("The server is running: http://localhost{port_suffix}  (Ctrl+C stops it)")
}

// ------------------------------------------------------- service runtime

define_windows_service!(ffi_service_main, service_main);

/// `fserver service`: hands control to the Service Control Manager.
pub fn dispatch() -> i32 {
    match service_dispatcher::start(SERVICE_NAME, ffi_service_main) {
        Ok(()) => 0,
        Err(e) => {
            crate::log_error!("this command is meant for the Service Control Manager: {e}");
            1
        }
    }
}

fn service_main(_arguments: Vec<OsString>) {
    if let Err(e) = run_service() {
        crate::log_error!("service: {e}");
    }
}

fn run_service() -> Result<(), String> {
    let stop = Arc::new(Notify::new());
    let stop_for_handler = stop.clone();
    let handler = move |control| -> ServiceControlHandlerResult {
        match control {
            ServiceControl::Stop | ServiceControl::Shutdown => {
                stop_for_handler.notify_one();
                ServiceControlHandlerResult::NoError
            }
            ServiceControl::Interrogate => ServiceControlHandlerResult::NoError,
            _ => ServiceControlHandlerResult::NotImplemented,
        }
    };
    let status = service_control_handler::register(SERVICE_NAME, handler).map_err(|e| e.to_string())?;
    let report = |state: ServiceState, exit_code: u32| {
        let accepted = if state == ServiceState::Running {
            ServiceControlAccept::STOP | ServiceControlAccept::SHUTDOWN
        } else {
            ServiceControlAccept::empty()
        };
        let result = status.set_service_status(ServiceStatus {
            service_type: ServiceType::OWN_PROCESS,
            current_state: state,
            controls_accepted: accepted,
            exit_code: if exit_code == 0 {
                ServiceExitCode::Win32(0)
            } else {
                ServiceExitCode::ServiceSpecific(exit_code)
            },
            checkpoint: 0,
            wait_hint: Duration::from_secs(10),
            process_id: None,
        });
        if let Err(e) = result {
            crate::log_error!("service status: {e}");
        }
    };

    report(ServiceState::StartPending, 0);
    let stop_signal = async move { stop.notified().await };
    let result = server::run_blocking(stop_signal, |_port| report(ServiceState::Running, 0));
    match &result {
        Ok(()) => report(ServiceState::Stopped, 0),
        Err(e) => {
            crate::log_error!("{e}");
            // A non-zero exit code makes Windows apply the restart policy.
            report(ServiceState::Stopped, 1);
        }
    }
    result
}

// ------------------------------------------------------ install / uninstall

fn wide(text: &str) -> Vec<u16> {
    std::ffi::OsStr::new(text).encode_wide().chain(std::iter::once(0)).collect()
}

fn is_elevated() -> bool {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::Security::{GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY};
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    // SAFETY: plain Win32 calls with valid pointers to local variables.
    unsafe {
        let mut token = std::mem::zeroed();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return false;
        }
        let mut elevation: TOKEN_ELEVATION = std::mem::zeroed();
        let mut size = 0u32;
        let ok = GetTokenInformation(
            token,
            TokenElevation,
            &mut elevation as *mut _ as *mut _,
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut size,
        );
        CloseHandle(token);
        ok != 0 && elevation.TokenIsElevated != 0
    }
}

/// Starts this executable again with administrator rights (UAC prompt) and
/// waits for it. Returns its exit code, or None if the prompt was refused.
fn run_elevated(command: &str) -> Option<i32> {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject, INFINITE};
    use windows_sys::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW};
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_HIDE;

    let exe = std::env::current_exe().ok()?;
    let file = wide(&exe.to_string_lossy());
    let verb = wide("runas");
    let parameters = wide(&format!("{command} --elevated"));
    // SAFETY: the structure is zero-initialised and filled with pointers to
    // buffers that outlive the call.
    unsafe {
        let mut info: SHELLEXECUTEINFOW = std::mem::zeroed();
        info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
        info.fMask = SEE_MASK_NOCLOSEPROCESS;
        info.lpVerb = verb.as_ptr();
        info.lpFile = file.as_ptr();
        info.lpParameters = parameters.as_ptr();
        info.nShow = SW_HIDE as i32;
        if ShellExecuteExW(&mut info) == 0 || info.hProcess.is_null() {
            return None;
        }
        WaitForSingleObject(info.hProcess, INFINITE);
        let mut code = 1u32;
        GetExitCodeProcess(info.hProcess, &mut code);
        CloseHandle(info.hProcess);
        Some(code as i32)
    }
}

fn netsh(arguments: &str) -> bool {
    Command::new("netsh")
        .raw_arg(arguments)
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map(|out| out.status.success())
        .unwrap_or(false)
}

fn remove_firewall_rules() {
    for rule in [FIREWALL_RULE_HTTP, FIREWALL_RULE_MDNS] {
        // Failure only means the rule was not there.
        netsh(&format!("advfirewall firewall delete rule name=\"{rule}\""));
    }
}

/// Inbound rules for this executable, private networks only: the web
/// interface (both possible ports) and mDNS.
fn add_firewall_rules(exe: &Path) -> Result<(), String> {
    remove_firewall_rules();
    let program = exe.to_string_lossy();
    let http = netsh(&format!(
        "advfirewall firewall add rule name=\"{FIREWALL_RULE_HTTP}\" dir=in action=allow \
         program=\"{program}\" profile=private protocol=TCP localport={},{} enable=yes",
        server::MAIN_PORT,
        server::FALLBACK_PORT
    ));
    let mdns = netsh(&format!(
        "advfirewall firewall add rule name=\"{FIREWALL_RULE_MDNS}\" dir=in action=allow \
         program=\"{program}\" profile=private protocol=UDP localport=5353 enable=yes"
    ));
    if http && mdns {
        Ok(())
    } else {
        Err("cannot add the firewall rules (netsh failed)".to_string())
    }
}

fn wait_for_state(
    service: &windows_service::service::Service,
    wanted: ServiceState,
    timeout: Duration,
) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        match service.query_status() {
            Ok(status) if status.current_state == wanted => return true,
            Ok(_) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(200)),
            _ => return false,
        }
    }
}

fn stop_service(service: &windows_service::service::Service) {
    if let Ok(status) = service.query_status() {
        if status.current_state != ServiceState::Stopped {
            let _ = service.stop();
            wait_for_state(service, ServiceState::Stopped, Duration::from_secs(20));
        }
    }
}

fn do_install() -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let manager = ServiceManager::local_computer(
        None::<&str>,
        ServiceManagerAccess::CONNECT | ServiceManagerAccess::CREATE_SERVICE,
    )
    .map_err(|e| format!("service manager: {e}"))?;

    let info = ServiceInfo {
        name: OsString::from(SERVICE_NAME),
        display_name: OsString::from(DISPLAY_NAME),
        service_type: ServiceType::OWN_PROCESS,
        // Starts with Windows, before anyone signs in.
        start_type: ServiceStartType::AutoStart,
        error_control: ServiceErrorControl::Normal,
        executable_path: exe.clone(),
        launch_arguments: vec![OsString::from("service")],
        dependencies: vec![ServiceDependency::Service(OsString::from("Tcpip"))],
        account_name: None, // LocalSystem
        account_password: None,
    };
    let access = ServiceAccess::QUERY_STATUS | ServiceAccess::START | ServiceAccess::STOP | ServiceAccess::CHANGE_CONFIG;
    let service = match manager.open_service(SERVICE_NAME, access) {
        Ok(existing) => {
            // Installing again updates the registration (for example after
            // the executable was moved).
            stop_service(&existing);
            existing.change_config(&info).map_err(|e| format!("update service: {e}"))?;
            existing
        }
        Err(_) => manager.create_service(&info, access).map_err(|e| format!("create service: {e}"))?,
    };
    service.set_description(TEXT_SERVICE_DESCRIPTION).map_err(|e| format!("description: {e}"))?;

    // Restart after a crash: three times with a short pause, counter reset daily.
    let restart = |seconds| ServiceAction {
        action_type: ServiceActionType::Restart,
        delay: Duration::from_secs(seconds),
    };
    service
        .update_failure_actions(ServiceFailureActions {
            reset_period: ServiceFailureResetPeriod::After(Duration::from_secs(24 * 3600)),
            reboot_msg: None,
            command: None,
            actions: Some(vec![restart(5), restart(5), restart(30)]),
        })
        .map_err(|e| format!("restart policy: {e}"))?;
    service
        .set_failure_actions_on_non_crash_failures(true)
        .map_err(|e| format!("restart policy: {e}"))?;

    add_firewall_rules(&exe)?;

    service.start::<&str>(&[]).map_err(|e| format!("start service: {e}"))?;
    if !wait_for_state(&service, ServiceState::Running, Duration::from_secs(20)) {
        return Err("the service did not reach the running state".to_string());
    }
    crate::log_info!("service installed: {}", exe.display());
    Ok(())
}

fn do_uninstall() -> Result<(), String> {
    let manager = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT)
        .map_err(|e| format!("service manager: {e}"))?;
    let access = ServiceAccess::QUERY_STATUS | ServiceAccess::STOP | ServiceAccess::DELETE;
    if let Ok(service) = manager.open_service(SERVICE_NAME, access) {
        stop_service(&service);
        service.delete().map_err(|e| format!("delete service: {e}"))?;
    }
    remove_firewall_rules();
    crate::log_info!("service uninstalled");
    Ok(())
}

fn print_log_tail() {
    let path = crate::logger::log_path();
    if let Ok(text) = std::fs::read_to_string(&path) {
        let lines: Vec<&str> = text.lines().collect();
        println!("{TEXT_LAST_LOG}");
        for line in lines.iter().skip(lines.len().saturating_sub(6)) {
            println!("  {line}");
        }
    }
}

/// Runs an install or uninstall step. Without administrator rights the
/// program restarts itself elevated and reports the result of that run.
fn privileged(command: &str, elevated_child: bool, action: fn() -> Result<(), String>, done: &str) -> i32 {
    if is_elevated() {
        return match action() {
            Ok(()) => {
                if !elevated_child {
                    println!("{done}");
                }
                0
            }
            Err(e) => {
                crate::log_error!("{command}: {e}");
                if !elevated_child {
                    println!("{TEXT_FAILED} {}", crate::logger::log_path().display());
                }
                1
            }
        };
    }
    println!("{TEXT_NEED_ADMIN}");
    match run_elevated(command) {
        Some(0) => {
            println!("{done}");
            if command == "install" {
                // Give the service a moment to write its start-up lines.
                std::thread::sleep(Duration::from_millis(1500));
                print_log_tail();
            }
            0
        }
        Some(code) => {
            println!("{TEXT_FAILED} {}", crate::logger::log_path().display());
            print_log_tail();
            code
        }
        None => {
            println!("{TEXT_ELEVATION_REFUSED}");
            1
        }
    }
}

pub fn install(elevated_child: bool) -> i32 {
    privileged("install", elevated_child, do_install, TEXT_INSTALLED)
}

pub fn uninstall(elevated_child: bool) -> i32 {
    privileged("uninstall", elevated_child, do_uninstall, TEXT_UNINSTALLED)
}
