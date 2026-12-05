use kfind::{
    Result,
    install::{self, Action, Fallback, WindowsScm},
};
use std::path::PathBuf;
fn main() {
    if let Err(e) = run() {
        eprintln!("kfind: {e}");
        std::process::exit(1);
    }
}
fn run() -> Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let command = args.first().and_then(|s| s.to_str()).unwrap_or("--help");
    // MONGSPLIT3: 이진 문서(HWP·PDF) 추출 자식 프로세스(색인 서비스가 띄운다).
    if command == kfind_doctext::child::EXTRACT_ARG {
        std::process::exit(kfind_doctext::child::serve());
    }
    if command == "--service" {
        return kfind::service::dispatch();
    }
    let base = std::env::var_os("ProgramData")
        .map(PathBuf::from)
        .ok_or("ProgramData unavailable")?
        .join(mongdang_ids::DATA_DIR);
    let base = args
        .windows(2)
        .find(|w| w[0] == "--data-root")
        .map(|w| PathBuf::from(&w[1]))
        .unwrap_or(base);
    let base = std::path::absolute(base)?;
    let scm = WindowsScm {
        executable: std::env::current_exe()?,
        index_root: base.join("index"),
    };
    match command {
        "--install" => match install::execute(&scm, Action::Install, &base) {
            Ok(()) => Ok(()),
            Err(e) => {
                // Only policy/access denial triggers the alternative prompt; other failures remain errors.
                let blocked = matches!(e.downcast_ref::<windows_service::Error>(),Some(windows_service::Error::Winapi(io)) if matches!(io.raw_os_error(),Some(5|1314|1260)));
                if !blocked {
                    return Err(e);
                }
                eprintln!("서비스 설치가 차단되었습니다: {e}");
                let config = std::env::var_os("LOCALAPPDATA")
                    .map(PathBuf::from)
                    .ok_or("LOCALAPPDATA unavailable")?
                    .join(mongdang_ids::DATA_DIR)
                    .join("kfind/settings.json");
                let mode = install::fallback(&config, || {
                    eprintln!("대체 방식 선택 (한 번만 질문): 1 예약 작업, 2 사용자 권한");
                    let mut answer = String::new();
                    std::io::stdin().read_line(&mut answer)?;
                    match answer.trim() {
                        "1" => Ok(Fallback::Task),
                        "2" => Ok(Fallback::User),
                        _ => Err("선택 취소 (저장 안 함)".into()),
                    }
                })?;
                println!("저장된 대체 방식: {mode:?}");
                match mode {
                    Fallback::User => user_mode(user_index()?, kfind::PIPE_NAME, true, None),
                    Fallback::Task => install_task(),
                }
            }
        },
        "--start" => install::execute(&scm, Action::Start, &base),
        "--restart" => install::execute(&scm, Action::Restart, &base),
        "--stop" => install::execute(&scm, Action::Stop, &base),
        "--uninstall" => install::execute(&scm, Action::Remove, &base),
        "--user" => user_mode(
            args.windows(2)
                .find(|w| w[0] == "--index-root")
                .map(|w| PathBuf::from(&w[1]))
                .unwrap_or(
                    std::env::var_os("LOCALAPPDATA")
                        .map(PathBuf::from)
                        .ok_or("LOCALAPPDATA unavailable")?
                        .join(mongdang_ids::DATA_DIR)
                        .join("index"),
                ),
            args.windows(2)
                .find(|w| w[0] == "--pipe-name")
                .and_then(|w| w[1].to_str())
                .unwrap_or(kfind::PIPE_NAME),
            auto_names_allowed(&args, std::env::var_os(mongdang_ids::FORBID_REAL_DATA_ENV).as_deref()),
            content_roots(&args),
        ),
        _ => {
            println!(
                "kfind --install | --start | --restart | --stop | --uninstall | --service | --user [--index-root DIR] [--no-auto-names] [--content-root DIR ...]\nSCM operations: [--data-root DIR]. Pipe: length-prefixed UTF-8 JSON (u32 little endian), query/cancel/status."
            );
            Ok(())
        }
    }
}
fn user_index() -> Result<PathBuf> {
    Ok(std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .ok_or("LOCALAPPDATA unavailable")?
        .join(mongdang_ids::DATA_DIR)
        .join("index"))
}
/// 시작 때 실제 사용자 폴더를 스스로 훑어도 되는 실행인지. 다음 가운데 하나라도 있으면 훑지 않는다.
/// - `--no-auto-names`: 명시적으로 끔(시험·진단용)
/// - `--index-root`·`--pipe-name`: 색인 위치나 파이프를 따로 준 시험·격리 실행(옵션을 빠뜨려도 막힌다)
/// - 환경 변수 `DOCFIT_FORBID_REAL_DATA=1`: 앱 시험이 띄운 자식 프로세스(옵션을 줄 수 없는 경로)
fn auto_names_allowed(args: &[std::ffi::OsString], forbid_real_data: Option<&std::ffi::OsStr>) -> bool {
    forbid_real_data.is_none_or(|v| v != "1")
        && !args
            .iter()
            .any(|a| a == "--no-auto-names" || a == "--index-root" || a == "--pipe-name")
}
/// `--content-root DIR`(여러 번): 본문 일꾼 등록 폴더. 없으면 None(저장된 것).
fn content_roots(args: &[std::ffi::OsString]) -> Option<Vec<String>> {
    let roots: Vec<String> = args
        .windows(2)
        .filter(|w| w[0] == "--content-root")
        .map(|w| w[1].to_string_lossy().into_owned())
        .collect();
    (!roots.is_empty()).then_some(roots)
}
fn user_mode(root: PathBuf, name: &str, auto_names: bool, content: Option<Vec<String>>) -> Result<()> {
    let runtime = tokio::runtime::Runtime::new()?;
    let (_sender, receiver) = tokio::sync::watch::channel(false);
    // 서비스 없이도 파일명 검색이 되도록 바탕 화면·문서·다운로드로 파일명 색인을 스스로 만든다.
    let auto_roots = if auto_names {
        kfind::names::default_user_roots_from_env()
    } else {
        Vec::new()
    };
    runtime.block_on(kfind::pipe::run_user_with_content(name, root, receiver, auto_roots, content))
}
fn install_task() -> Result<()> {
    let exe = std::env::current_exe()?;
    let action = format!("\"{}\" --user", exe.display());
    let status = std::process::Command::new("schtasks.exe")
        .args([
            "/Create",
            "/TN",
            kfind::SERVICE_NAME,
            "/SC",
            "ONLOGON",
            "/TR",
            &action,
            "/RL",
            "LIMITED",
        ])
        .status()?;
    if !status.success() {
        return Err("scheduled task installation failed".into());
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::auto_names_allowed;

    #[test]
    fn only_the_plain_user_run_indexes_the_users_folders() {
        let args = |v: &[&str]| v.iter().map(std::ffi::OsString::from).collect::<Vec<_>>();
        let allowed = |v: &[&str], env: Option<&str>| {
            auto_names_allowed(&args(v), env.map(std::ffi::OsStr::new))
        };
        assert!(allowed(&["--user"], None));
        assert!(allowed(&["--user"], Some("0")));
        assert!(!allowed(&["--user", "--index-root", "x"], None));
        assert!(!allowed(&["--user", "--pipe-name", "x"], None));
        assert!(!allowed(&["--user", "--no-auto-names"], None));
        assert!(!allowed(&["--user"], Some("1")));
    }
}
