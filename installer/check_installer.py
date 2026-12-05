"""MONGSPLIT4 설치 프로그램 초안 검사(실제 설치는 하지 않는다).

1. 문법: Inno Setup 컴파일러(ISCC)로 임시 출력 폴더에 컴파일만 한다(설치 프로그램을 실행하지 않음).
2. 정적 규칙: 사용자 설치(PrivilegesRequired=lowest), HKLM·모든 사용자 폴더·서비스 없음, 레지스트리는 HKCU Run 값 하나
   (자동 실행 작업을 골랐을 때만, 기본 꺼짐, 제거 때 지움), 제거 전 앱 끄기(--quit), 판 번호를 스크립트에 고정하지 않음.
   MONGSPLIT5: 단축키 안내(기본 단축키를 잠깐 등록했다 푸는 검사, 대안 순서·창 클래스가 crates/ids 와 같음),
   제거 때 이 사용자의 사용자 모드 색인(mongdang-index.exe)만 끄기, 사용자 데이터 고르기(색인만·모두·남기기).
3. 가짜 설치 폴더 흉내: [Files] 를 임시 폴더 안 가짜 {app} 에 복사하고, 가짜 사용자 데이터 폴더를 만든 뒤 제거 규칙
   ([UninstallDelete]·설치 파일 지우기·[Code] 의 데이터 지우기)을 흉내 내어 결과를 확인한다. 모든 경로는 임시 폴더 안.

쓰기: python installer/check_installer.py --build-dir <release 폴더> [--iscc <ISCC.exe>] [--keep]
"""
from __future__ import annotations

import argparse
import os
import re
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
SCRIPT = HERE / "mongdang.iss"
IDS = HERE.parent / "crates" / "ids" / "src" / "lib.rs"


def ids_consts() -> dict:
    """crates/ids 의 독립 식별자(앱과 설치 프로그램이 같은 값을 쓰는지 대조)."""
    text = IDS.read_text(encoding="utf-8")
    top = text.split("pub mod linked", 1)[0]
    out: dict = dict(re.findall(r'pub const (\w+): &str = "([^"]*)";', top))
    m = re.search(r"pub const HOTKEY_FALLBACKS: &\[&str\] = &\[([^\]]*)\]", top)
    out["HOTKEY_FALLBACKS"] = re.findall(r'"([^"]*)"', m.group(1)) if m else []
    return out


def sections(text: str) -> dict[str, list[str]]:
    out: dict[str, list[str]] = {}
    cur = ""
    for raw in text.splitlines():
        line = raw.strip()
        if not line or line.startswith(";"):
            continue
        m = re.fullmatch(r"\[(\w+)\]", line)
        if m:
            cur = m.group(1)
            out.setdefault(cur, [])
            continue
        out.setdefault(cur, []).append(line)
    return out


def entry(line: str) -> dict[str, str]:
    """`Name: "x"; Flags: a b` → {name: x, flags: "a b"}. 따옴표 안 `""` 는 따옴표 하나."""
    out: dict[str, str] = {}
    for m in re.finditer(r'(\w+):\s*("(?:[^"]|"")*"|[^;]*)\s*(?:;|$)', line):
        v = m.group(2).strip()
        if v.startswith('"') and v.endswith('"'):
            v = v[1:-1].replace('""', '"')
        out[m.group(1).lower()] = v
    return out


def defines(text: str, build_dir: str) -> dict[str, str]:
    d = {k: v for k, v in re.findall(r'#define\s+(\w+)\s+"([^"]*)"', text)}
    d["BuildDir"] = build_dir
    return d


def expand(s: str, d: dict[str, str], consts: dict[str, Path] | None = None) -> str:
    s = re.sub(r"\{#(\w+)\}", lambda m: d[m.group(1)], s)
    if consts:
        s = re.sub(r"\{(\w+)\}", lambda m: str(consts[m.group(1)]) if m.group(1) in consts else m.group(0), s)
    return s


def fail(msg: str) -> None:
    print("실패:", msg)
    sys.exit(1)


def static_rules(text: str, sec: dict[str, list[str]]) -> None:
    body = "\n".join(l for l in text.splitlines() if not l.strip().startswith(";"))
    setup = {k.strip().lower(): v.strip() for k, v in (l.split("=", 1) for l in sec["Setup"] if "=" in l)}
    if setup.get("privilegesrequired") != "lowest":
        fail("사용자 설치가 아님(PrivilegesRequired)")
    if setup.get("privilegesrequiredoverridesallowed", "") != "":
        fail("관리자 설치로 바꿀 수 있음")
    if not setup.get("defaultdirname", "").startswith("{localappdata}"):
        fail("설치 위치가 사용자 폴더가 아님")
    for bad in ["HKLM", "HKA", "HKCR", "{commonpf", "{pf}", "{autopf}", "{commonappdata}", "{commondesktop}", "{commonprograms}", "sc.exe", "--service"]:
        if bad.lower() in body.lower():
            fail(f"모든 사용자·시스템 범위 항목: {bad}")
    if re.search(r'AppVersion\s+"\d', text):
        fail("판 번호를 스크립트에 고정함")
    regs = [entry(l) for l in sec.get("Registry", [])]
    if len(regs) != 1:
        fail(f"레지스트리 항목은 자동 실행 하나여야 함: {len(regs)}")
    r = regs[0]
    if r["root"] != "HKCU" or r["subkey"] != r"Software\Microsoft\Windows\CurrentVersion\Run" or r.get("tasks") != "autostart":
        fail(f"자동 실행 값이 아님: {r}")
    if "uninsdeletevalue" not in r.get("flags", ""):
        fail("제거할 때 자동 실행 값을 지우지 않음")
    if r["valuedata"] != '"{app}\\{#AppExe}" --hidden':
        fail(f"자동 실행 명령이 앱(ktm install::startup_command)과 다름: {r['valuedata']}")
    tasks = {entry(l)["name"]: entry(l) for l in sec["Tasks"]}
    if "unchecked" not in tasks["autostart"].get("flags", ""):
        fail("자동 실행 기본값이 켜짐")
    if not any("--quit" in l for l in sec.get("UninstallRun", [])):
        fail("제거 전에 앱을 끄지 않음")
    code = "\n".join(sec.get("Code", []))
    if "UninstallSilent" not in code or "MsgBox" not in code or "{param:PURGE|0}" not in code:
        fail("사용자 데이터 지우기를 묻지 않거나 조용한 제거에서 지움")
    # MONGSPLIT5: 사용자 데이터 고르기 — 색인만 / 모두 / 남기기(기본, 조용한 제거).
    for need in ["'색인만 지우기'", "'색인과 설정 모두 지우기'", "'남기기'", "Data + '\\index'", "What := 'index'", "What := 'all'"]:
        if need not in code:
            fail(f"사용자 데이터 고르기가 빠짐: {need}")
    if not re.search(r"if What = 'all' then\s+DelTree\(Data,", code):
        fail("모두 지우기가 '모두'를 고른 때에만 일어나지 않음")
    if not re.search(r"\(What = 'index'\) and DirExists\(Index\) then\s+DelTree\(Index,", code):
        fail("색인만 지우기가 색인 폴더만 지우지 않음")
    # MONGSPLIT5: 제거 때 이 사용자의 사용자 모드 색인만 끈다(다른 사용자·서비스는 건드리지 않음).
    d = defines(text, "")
    kills = [entry(l) for l in sec.get("UninstallRun", []) if "taskkill" in l.lower()]
    if len(kills) != 1:
        fail("제거 때 사용자 모드 색인(mongdang-index.exe)을 끄지 않음")
    k = expand(kills[0].get("parameters", ""), d)
    if f'IMAGENAME eq {d["IndexExe"]}' not in k or "USERNAME eq {username}" not in k or "/IM" in k.upper().split():
        fail(f"색인 끄기가 이 사용자의 mongdang-index.exe 로 좁혀지지 않음: {k}")
    # MONGSPLIT5: 단축키 안내 — 앱과 같은 기본값·대안 순서·창 클래스, 등록해 본 단축키는 곧바로 푼다.
    ids = ids_consts()
    if d.get("Hotkey") != ids.get("DEFAULT_HOTKEY"):
        fail(f"기본 단축키가 앱과 다름: {d.get('Hotkey')} != {ids.get('DEFAULT_HOTKEY')}")
    fallbacks = [x.strip() for x in d.get("HotkeyFallbacks", "").split("→")]
    if fallbacks != ids["HOTKEY_FALLBACKS"]:
        fail(f"대안 단축키 순서가 앱과 다름: {fallbacks} != {ids['HOTKEY_FALLBACKS']}")
    if d.get("WindowClass") != ids.get("WINDOW_CLASS") or d.get("DataDir") != ids.get("DATA_DIR"):
        fail("창 클래스·자료 폴더 이름이 앱과 다름")
    if "RegisterHotKey(" not in code or "UnregisterHotKey(" not in code or "CreateOutputMsgPage(" not in code:
        fail("단축키 충돌 안내가 없음")
    probe = code.split("function DefaultHotkeyFree", 1)[-1].split("end;", 1)[0]
    if not re.search(r"Result := RegisterHotKey\(0, (\w+),[^;]*;\s*if Result then\s*UnregisterHotKey\(0, \1\);", probe):
        fail("단축키를 등록해 보고 곧바로 풀지 않음")
    print("정적 규칙: 통과")


def compile_script(iscc: str, build_dir: str, out: Path) -> Path:
    cmd = [iscc, "/Q", f"/O{out}", f"/DBuildDir={build_dir}", "/DAppVersion=0.0.0-check", str(SCRIPT)]
    r = subprocess.run(cmd, capture_output=True, text=True, encoding="utf-8", errors="replace")
    if r.returncode != 0:
        print(r.stdout, r.stderr)
        fail(f"ISCC 종료 코드 {r.returncode}")
    setup = out / "mongdang-setup.exe"
    if not setup.is_file():
        fail("설치 프로그램 파일이 없음")
    print(f"문법(ISCC 컴파일): 통과, {setup.stat().st_size:,}바이트(실행하지 않음)")
    return setup


def simulate(text: str, sec: dict[str, list[str]], build_dir: str, root: Path) -> None:
    d = defines(text, build_dir)
    consts = {
        "app": root / "LocalAppData" / "Programs" / d["AppId"],
        "localappdata": root / "LocalAppData",
        "userprograms": root / "StartMenu",
        "userdesktop": root / "Desktop",
    }
    # 설치: [Files] 복사.
    installed: list[Path] = []
    for l in sec["Files"]:
        e = entry(l)
        src = Path(expand(e["source"], d)) if Path(expand(e["source"], d)).is_absolute() else (HERE / expand(e["source"], d))
        if not src.is_file():
            fail(f"원본 파일 없음: {e['source']}")
        dest_dir = Path(expand(e["destdir"], d, consts))
        if consts["app"] not in [dest_dir, *dest_dir.parents]:
            fail(f"설치 폴더 밖에 씀: {e['destdir']}")
        dest_dir.mkdir(parents=True, exist_ok=True)
        dest = dest_dir / e.get("destname", src.name)
        shutil.copyfile(src, dest)
        installed.append(dest)
    for p in [consts["app"] / d["AppExe"], consts["app"] / d["IndexExe"]]:
        if not p.is_file():
            fail(f"설치되지 않음: {p.name}")
    # 앱이 쓴 것 흉내: 설치 폴더 기록, 사용자 데이터(색인·설정).
    (consts["app"] / "logs").mkdir()
    (consts["app"] / "logs" / "app.log").write_text("x")
    data = consts["localappdata"] / d["DataDir"]
    (data / "index").mkdir(parents=True)
    (data / "settings.json").write_text("{}")
    outside = root / "다른 앱 자료.txt"
    outside.write_text("남아야 함")

    def uninstall(purge) -> None:
        for p in installed:
            p.unlink(missing_ok=True)
        for l in sec.get("UninstallDelete", []):
            e = entry(l)
            p = Path(expand(e["name"], d, consts))
            if root not in p.parents:
                fail(f"제거 규칙이 가짜 폴더 밖을 가리킴: {e['name']}")
            if e["type"] == "filesandordirs" and p.exists():
                shutil.rmtree(p)
            elif e["type"] == "dirifempty" and p.is_dir() and not any(p.iterdir()):
                p.rmdir()
        if purge == "index" and (data / "index").exists():
            shutil.rmtree(data / "index")
        elif purge is True and data.exists():
            shutil.rmtree(data)

    uninstall(purge=False)
    if consts["app"].exists():
        fail(f"제거 뒤 설치 폴더가 남음: {sorted(x.name for x in consts['app'].rglob('*'))}")
    if not (data / "settings.json").exists():
        fail("묻지 않고 사용자 데이터를 지움")
    # MONGSPLIT5: 색인만 지우기 → 설정은 남는다.
    uninstall(purge="index")
    if (data / "index").exists() or not (data / "settings.json").exists():
        fail("색인만 지우기가 색인만 지우지 않음")
    uninstall(purge=True)
    if data.exists():
        fail("사용자 데이터 지우기를 골랐는데 남음")
    if not outside.exists():
        fail("다른 자료를 지움")
    print("가짜 설치 폴더 흉내: 설치 → 제거(데이터 남김) → 색인만 지우기 → 데이터 모두 지우기, 통과")


def main() -> None:
    ap = argparse.ArgumentParser()
    ap.add_argument("--build-dir", required=True)
    ap.add_argument("--iscc", default=shutil.which("iscc") or "ISCC.exe")
    ap.add_argument("--keep", action="store_true")
    a = ap.parse_args()
    text = SCRIPT.read_text(encoding="utf-8")
    sec = sections(text)
    static_rules(text, sec)
    tmp = Path(tempfile.mkdtemp(prefix="mongsplit4-installer-"))
    try:
        compile_script(a.iscc, os.path.abspath(a.build_dir), tmp / "out")
        simulate(text, sec, os.path.abspath(a.build_dir), tmp / "fake")
    finally:
        if not a.keep:
            shutil.rmtree(tmp, ignore_errors=True)
    print("모두 통과")


if __name__ == "__main__":
    main()
