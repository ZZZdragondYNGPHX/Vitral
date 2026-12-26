use serde_json::{json, Value};
use std::{env, fs, path::PathBuf, process::ExitCode, time::Duration};
use vitral_core::{
    commands::{self, Result},
    VitralCore,
};

pub const USAGE: &str = "vitral send [--json] FILE [FILE...]
vitral filebox list [--refresh] [--json]
vitral filebox download ID [--dir DIR] [--json]
vitral filebox delete ID [--json]";

enum Engine {
    Local(VitralCore),
    #[cfg(any(windows, target_os = "linux"))]
    Host,
}

#[cfg(any(windows, target_os = "linux"))]
fn host_error(error: Box<dyn std::error::Error>) -> Box<dyn std::error::Error> {
    if error.to_string().contains("unknown command") {
        "请重启正在运行的输入法或宿主，以启用 Vitral 的新文件盒。".into()
    } else {
        error
    }
}

impl Engine {
    fn connect() -> Result<Self> {
        #[cfg(target_os = "linux")]
        if bus_call(&[
            "org.freedesktop.DBus",
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            "NameHasOwner",
            "s",
            "dev.vitral.IME",
        ])
        .is_ok_and(|v| v == true)
        {
            return Ok(Self::Host);
        }
        #[cfg(windows)]
        match vitral_host_win::windows_host::probe("is-pure-offline", &json!({})) {
            Ok(_) => return Ok(Self::Host),
            Err(e)
                if e.downcast_ref::<std::io::Error>()
                    .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound) => {}
            Err(e) => return Err(host_error(e)),
        }
        Ok(Self::Local(local_core()?))
    }

    // Select the transport once. A lost reply must never replay a mutation.
    fn call(&self, name: &str, args: Value) -> Result<Value> {
        match self {
            Self::Local(core) => commands::execute(core, name, &args),
            #[cfg(target_os = "linux")]
            Self::Host => {
                let result = bus_call(&[
                    "dev.vitral.IME",
                    "/dev/vitral/IME",
                    "dev.vitral.IME",
                    "Command",
                    "ss",
                    name,
                    &args.to_string(),
                ])
                .map_err(host_error)?;
                Ok(serde_json::from_str(
                    result.as_str().ok_or("无效的 D-Bus 响应")?,
                )?)
            }
            #[cfg(windows)]
            Self::Host => vitral_host_win::windows_host::probe_with_timeout(
                "",
                name,
                &args,
                Duration::from_secs(600),
            )
            .map_err(host_error),
        }
    }

    fn transfer(&self, command: &str, args: Value, quiet: bool) -> Result<Value> {
        let start = self.call(command, args)?;
        let task = start["task_id"].as_str().ok_or("缺少任务 ID")?;
        let mut last = None;
        loop {
            let status = self.call("filebox-transfer-status", json!({"task_id":task}))?;
            let row = &status["tasks"][0];
            if row["task_id"] != task {
                return Err("传输任务已失效".into());
            }
            if row["state"] != "running" {
                return Ok(row.clone());
            }
            let done = row["bytes_done"].as_u64();
            if !quiet && last != done {
                eprintln!(
                    "{}  {} / {} B",
                    row["file_name"], row["bytes_done"], row["bytes_total"]
                );
                last = done;
            }
            std::thread::sleep(Duration::from_millis(400));
        }
    }
}

#[cfg(target_os = "linux")]
fn bus_call(args: &[&str]) -> Result<Value> {
    let output = std::process::Command::new("busctl")
        .args([
            "--user",
            "--json=short",
            "--auto-start=no",
            "--timeout=600s",
            "call",
        ])
        .args(args)
        .output()?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr)
            .trim()
            .to_owned()
            .into());
    }
    Ok(serde_json::from_slice::<Value>(&output.stdout)?["data"][0].take())
}

#[cfg(not(windows))]
fn directories() -> Result<(PathBuf, PathBuf)> {
    let base = |key: &str, fallback: &str| -> Result<PathBuf> {
        if let Some(path) = env::var_os(key)
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
        {
            return Ok(path);
        }
        Ok(PathBuf::from(env::var_os("HOME").ok_or("缺少 HOME")?).join(fallback))
    };
    Ok((
        base("XDG_DATA_HOME", ".local/share")?.join("vitral"),
        base("XDG_CONFIG_HOME", ".config")?.join("vitral"),
    ))
}

#[cfg(windows)]
fn directories() -> Result<(PathBuf, PathBuf)> {
    Ok((
        PathBuf::from(env::var_os("LOCALAPPDATA").ok_or("缺少 LOCALAPPDATA")?).join("Vitral"),
        vitral_host_win::windows_host::settings_path()?
            .parent()
            .unwrap()
            .to_owned(),
    ))
}

fn local_core() -> Result<VitralCore> {
    let (data, config) = directories()?;
    let mut cfg: Value = match fs::read(config.join("settings.json")) {
        Ok(bytes) => serde_json::from_slice(&bytes)?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            match fs::read(data.join("settings.json")) {
                Ok(bytes) => serde_json::from_slice(&bytes)?,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => json!({}),
                Err(e) => return Err(e.into()),
            }
        }
        Err(e) => return Err(e.into()),
    };
    cfg.as_object_mut()
        .ok_or("设置文件格式无效")?
        .retain(|_, v| !v.is_null());
    if let Some(peers) = cfg.get_mut("known_devices").and_then(Value::as_array_mut) {
        for peer in peers.iter_mut().filter_map(Value::as_object_mut) {
            peer.retain(|_, v| !v.is_null());
        }
    }
    #[cfg(not(windows))]
    {
        if let Ok(ini) =
            fs::read_to_string(config.with_file_name("Vitral").join("Installation.conf"))
        {
            if let Some(id) = ini.lines().find_map(|l| l.strip_prefix("id=")) {
                cfg["device_id"] = json!(id.trim());
            }
        }
        if let Ok(name) = fs::read_to_string("/proc/sys/kernel/hostname") {
            cfg["device_name"] = json!(name.trim());
        }
    }
    #[cfg(windows)]
    {
        if let Ok(id) = fs::read_to_string(data.join("device-id")) {
            cfg["device_id"] = json!(id.trim());
        }
        cfg["device_name"] = json!(env::var("COMPUTERNAME").unwrap_or_else(|_| "Windows".into()));
        cfg["platform"] = json!("windows");
    }
    cfg["data_dir"] = json!(data);
    cfg["background_sync"] = json!(false);
    Ok(VitralCore::init(&cfg.to_string())?)
}

fn execute(args: &[&str], quiet: bool) -> Result<Value> {
    match args {
        ["send", files @ ..] if !files.is_empty() && files.iter().all(|f| !f.starts_with("--")) => {
            let engine = Engine::connect()?;
            let mut tasks = Vec::new();
            for path in files {
                let result = std::path::absolute(path).map_err(Into::into).and_then(|p| {
                    engine.transfer("filebox-upload-start", json!({"path":p}), quiet)
                });
                tasks.push(result.unwrap_or_else(
                    |e| json!({"file_name":path,"state":"failed","error":e.to_string()}),
                ));
            }
            Ok(json!({"tasks":tasks}))
        }
        ["filebox", "list"] | ["filebox", "list", "--refresh"] => Engine::connect()?.call(
            if args.len() == 3 {
                "filebox-refresh"
            } else {
                "filebox-list"
            },
            json!({}),
        ),
        ["filebox", "download", id] | ["filebox", "download", id, "--dir", _] => {
            let dir = args.get(4).map(std::path::absolute).transpose()?;
            let row = Engine::connect()?.transfer(
                "filebox-download-start",
                json!({"id":id,"target_dir":dir}),
                quiet,
            )?;
            Ok(json!({"tasks":[row]}))
        }
        ["filebox", "delete", id] => Engine::connect()?.call("filebox-delete", json!({"id":id})),
        _ => Err(USAGE.into()),
    }
}

pub fn run(args: &[String]) -> ExitCode {
    let json = args.iter().any(|a| a == "--json");
    let args: Vec<_> = args
        .iter()
        .map(String::as_str)
        .filter(|a| *a != "--json")
        .collect();
    let output = execute(&args, json).unwrap_or_else(|e| json!({"error":e.to_string()}));
    let mut success = !output["error"].is_string() && output["deleted"] != false;
    if json {
        println!("{output}");
    } else if let Some(e) = output["error"].as_str() {
        eprintln!("{e}");
    } else if let Some(files) = output["files"].as_array() {
        println!("文件盒共 {} 项", files.len());
        for f in files {
            println!(
                "{}  {} B  {}  {}",
                f["id"].as_str().unwrap_or(""),
                f["size_bytes"],
                f["sender_device_name"],
                f["file_name"]
            );
        }
        if output["failed_count"].as_u64().unwrap_or(0) > 0 {
            eprintln!("有 {} 项读取失败", output["failed_count"]);
        }
    } else if let Some(deleted) = output["deleted"].as_bool() {
        println!(
            "{}",
            if !deleted {
                "文件不存在或尚未刷新"
            } else if output["cleanup_pending"] == true {
                "已删除，等待清理数据"
            } else {
                "已删除"
            }
        );
    }
    if let Some(tasks) = output["tasks"].as_array() {
        for t in tasks {
            success &= t["state"] == "completed";
            if !json {
                if t["state"] == "completed" {
                    println!(
                        "已完成  {}  {}",
                        t["id"].as_str().unwrap_or(""),
                        t["local_path"].as_str().unwrap_or("")
                    );
                } else {
                    eprintln!("{}  {}", t["file_name"], t["error"]);
                }
            }
        }
    }
    if success {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
