use anyhow::{bail, Result};

/// Supported shells for `glyphst-files shell-init <shell>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellKind {
    Bash,
    Zsh,
    Fish,
    Nushell,
    Elvish,
    PowerShell,
}

impl ShellKind {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "bash" => Some(Self::Bash),
            "zsh" => Some(Self::Zsh),
            "fish" => Some(Self::Fish),
            "nushell" | "nu" => Some(Self::Nushell),
            "elvish" => Some(Self::Elvish),
            "powershell" | "pwsh" => Some(Self::PowerShell),
            _ => None,
        }
    }
}

/// Validate a shell function name passed to `--cmd <name>` (rejects shell metacharacters).
pub fn validate_wrapper_cmd(cmd: &str) -> Result<()> {
    let mut chars = cmd.chars();
    let Some(first) = chars.next() else {
        bail!("--cmd wrapper name cannot be empty");
    };
    if !(first.is_ascii_alphabetic() || first == '_') {
        bail!(
            "invalid wrapper name '{cmd}': must start with an ASCII letter or '_'"
        );
    }
    if !chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-')) {
        bail!(
            "invalid wrapper name '{cmd}': only ASCII letters, digits, '_', and '-' are allowed"
        );
    }
    Ok(())
}

/// Generate a Yazi-compatible shell wrapper function that changes the parent shell's working
/// directory to the directory active in `glyphst-files` upon exit.
pub fn generate_shell_init(shell: ShellKind, cmd_name: &str) -> Result<String> {
    validate_wrapper_cmd(cmd_name)?;
    let script = match shell {
        ShellKind::Bash | ShellKind::Zsh => format!(
            r#"function {cmd_name}() {{
	local tmp cwd
	tmp="$(mktemp -t "glyphst-files-cwd.XXXXXX")"
	command glyphst-files "$@" --cwd-file="$tmp"
	IFS= read -r -d '' cwd < "$tmp" || true
	[ -n "$cwd" ] && [ "$cwd" != "$PWD" ] && [ -d "$cwd" ] && builtin cd -- "$cwd" || builtin true
	command rm -f -- "$tmp"
}}
"#
        ),
        ShellKind::Fish => format!(
            r#"function {cmd_name}
	set tmp (mktemp -t "glyphst-files-cwd.XXXXXX")
	command glyphst-files $argv --cwd-file="$tmp"
	if read -z cwd < "$tmp"; and [ -n "$cwd" ]; and [ "$cwd" != "$PWD" ]; and test -d "$cwd"
		builtin cd -- "$cwd"
	end
	command rm -f -- "$tmp"
end
"#
        ),
        ShellKind::Nushell => format!(
            r#"def --env {cmd_name} [...args] {{
	let tmp = (mktemp -t "glyphst-files-cwd.XXXXXX")
	^glyphst-files ...$args --cwd-file $tmp
	let cwd = (open $tmp)
	if $cwd != "" and $cwd != $env.PWD and ($cwd | path exists) {{
		cd $cwd
	}}
	rm -fp $tmp
}}
"#
        ),
        ShellKind::Elvish => format!(
            r#"fn {cmd_name} {{|@args|
	use path
	var tmp = (mktemp -t "glyphst-files-cwd.XXXXXX")
	defer {{ rm -f $tmp }}
	try {{
		glyphst-files $@args --cwd-file=$tmp
	}} finally {{
		var cwd = (slurp < $tmp)
		if (and (not-eq $cwd "") (not-eq $cwd $pwd) (path:is-dir $cwd)) {{
			cd $cwd
		}}
	}}
}}
"#
        ),
        ShellKind::PowerShell => format!(
            r#"function {cmd_name} {{
	$tmp = [System.IO.Path]::GetTempFileName()
	try {{
		glyphst-files @args --cwd-file="$tmp"
		$cwd = [System.IO.File]::ReadAllText($tmp)
		if (-not [String]::IsNullOrEmpty($cwd) -and $cwd -ne $PWD.Path -and (Test-Path -LiteralPath $cwd -PathType Container)) {{
			Set-Location -LiteralPath $cwd
		}}
	}} finally {{
		Remove-Item -Path $tmp -ErrorAction SilentlyContinue
	}}
}}
"#
        ),
    };
    Ok(script)
}

fn print_shell_init_help() {
    println!(
        "glyphst-files shell-init — generate shell wrapper for cd-on-quit integration\n\n\
         USAGE:\n  \
           glyphst-files shell-init <bash|zsh|fish|nushell|elvish|powershell> [--cmd <name>]\n\n\
         OPTIONS:\n  \
           --cmd <name>    Shell wrapper function name (default: gf)\n  \
           -h, --help      Show this help message\n\n\
         EXAMPLES:\n  \
           eval \"$(glyphst-files shell-init zsh)\"\n  \
           eval \"$(glyphst-files shell-init bash --cmd y)\"\n  \
           glyphst-files shell-init fish | source"
    );
}

pub fn run_shell_init(args: &[String]) -> Result<()> {
    if args.is_empty() || args.iter().any(|a| matches!(a.as_str(), "-h" | "--help")) {
        print_shell_init_help();
        return Ok(());
    }

    let mut shell: Option<ShellKind> = None;
    let mut cmd_name = "gf".to_string();
    let mut i = 0usize;
    while i < args.len() {
        let a = &args[i];
        if a == "--cmd" {
            let Some(name) = args.get(i + 1) else {
                bail!("--cmd requires a wrapper function name");
            };
            cmd_name = name.clone();
            i += 2;
            continue;
        }
        if let Some(name) = a.strip_prefix("--cmd=") {
            cmd_name = name.to_string();
            i += 1;
            continue;
        }
        if shell.is_none() {
            shell = Some(ShellKind::parse(a).ok_or_else(|| {
                anyhow::anyhow!(
                    "unsupported shell '{a}' (expected: bash, zsh, fish, nushell, elvish, powershell)"
                )
            })?);
            i += 1;
            continue;
        }
        bail!("unexpected argument '{a}' (run `glyphst-files shell-init --help`)");
    }

    let Some(shell) = shell else {
        bail!("missing shell name (expected: bash, zsh, fish, nushell, elvish, powershell)");
    };

    let script = generate_shell_init(shell, &cmd_name)?;
    print!("{script}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generates_valid_wrappers_for_all_shells_and_validates_cmd_names() {
        for (raw, expected_snippet) in [
            ("bash", "function gf()"),
            ("zsh", "IFS= read -r -d '' cwd < \"$tmp\" || true"),
            ("fish", "read -z cwd < \"$tmp\""),
            ("nushell", "def --env gf [...args]"),
            ("nu", "let cwd = (open $tmp)"),
            ("elvish", "fn gf {|@args|"),
            ("powershell", "Set-Location -LiteralPath $cwd"),
            ("pwsh", "--cwd-file=\"$tmp\""),
        ] {
            let kind = ShellKind::parse(raw).expect(raw);
            let script = generate_shell_init(kind, "gf").unwrap();
            assert!(
                script.contains(expected_snippet),
                "shell `{raw}` missing `{expected_snippet}`:\n{script}"
            );
            assert!(script.contains("--cwd-file"));
        }

        let custom = generate_shell_init(ShellKind::Zsh, "y").unwrap();
        assert!(custom.contains("function y()"));

        assert!(validate_wrapper_cmd("").is_err());
        assert!(validate_wrapper_cmd("1bad").is_err());
        assert!(validate_wrapper_cmd("gf;rm -rf /").is_err());
        assert!(validate_wrapper_cmd("my_gf-2").is_ok());
    }
}
