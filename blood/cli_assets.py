"""Embed the project's own clap help and completions in a native Blood entry point."""
import json
import subprocess
import sys


def literal(*args):
    text = subprocess.check_output([sys.argv[1], *args], text=True)
    return json.dumps(text, ensure_ascii=False).replace("$", "$$")


commands = ("connect status pull push sync events today week new discard invites rsvp "
            "config calendars doctor update completions").split()
print("""namespace caldir.cli

fn help(name: str) -> str {
    match name {""")
for cmd in commands:
    print(f'        "{cmd}" => {literal(cmd, "--help")},')
print(f'        _ => {literal("--help")}')
print("""    }
}

fn completion(shell: str) -> str {
    match shell {""")
for shell in ["bash", "elvish", "fish", "powershell", "zsh"]:
    print(f'        "{shell}" => {literal("completions", shell)},')
print("""        _ => ""
    }
}

pub fn main() needs { std.sys.Stdio, std.sys.Env, std.sys.Fs, std.sys.Process, std.sys.Clock, std.sys.Random, std.sys.Net, std.sys.Tty, std.os.Libc }
    fails { std.sys.IoError } {
    let args = std.os.args()
    if args.len() == 0 {
        std.sys.Stdio.write_err_bytes(help(""))?
        std.sys.Process.exit(2)
    }""")
print(f'    let version = {literal("--version")}')
print("""    let cmd = ""
    let subarg = ""
    let skip = false
    for arg in args {
        if skip { skip = false; continue }
        if arg == "--" { break }
        if arg == "--timeout" { skip = true; continue }
        if arg is "--help" | "-h" { std.sys.Stdio.write_out(help(cmd))?; return }
        if cmd == "" && (arg is "--version" | "-V") { std.sys.Stdio.write_out(version)?; return }
        if !arg.starts_with("-") {
            if cmd == "" { cmd = arg.clone() } else { subarg = arg.clone() }
        }
    }
    if cmd == "help" {
        std.sys.Stdio.write_out(help(subarg))?
        return
    }
    let shell = if cmd == "completions" { completion(subarg) } else { "" }
    caldir.cli_run(args, shell, std.text.trim(std.text.replace(version, "caldir-cli ", "")).clone())
}""")
