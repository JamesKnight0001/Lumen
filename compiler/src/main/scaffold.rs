//! `lumen new`.

use super::*;

pub(super) fn scaffold(dir: &std::path::Path, name: &str, is_lib: bool) {
    if dir != std::path::Path::new(".") {
        if dir.exists() {
            fatal(&format!("error: '{}' already exists", dir.display()));
        }
        if let Err(e) = std::fs::create_dir_all(dir) {
            fatal(&format!("error: cannot create '{}': {e}", dir.display()));
        }
    }

    let safe_ident: String = name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' })
        .collect();
    let entry_rel = if is_lib { "src/lib.lm" } else { "src/main.lm" };
    let manifest_toml = format!(
        "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\ndescription = \"{name} Lumen {}\"\nlicense = \"MIT\"\nentry = \"{entry_rel}\"\n\n[dependencies]\n",
        if is_lib { "library package" } else { "application" }
    );
    let gitignore = "*.exe\n*.s\n*_rt.c\nlumen_modules/\n";

    let write = |rel: &str, contents: &str| {
        let p = dir.join(rel);
        if let Some(parent) = p.parent() {
            if let Err(e) = std::fs::create_dir_all(parent) {
                fatal(&format!("error: cannot create {}: {e}", parent.display()));
            }
        }
        if let Err(e) = std::fs::write(&p, contents) {
            fatal(&format!("error: cannot write {}: {e}", p.display()));
        }
    };

    write("lumen.toml", &manifest_toml);
    write(".gitignore", gitignore);

    if is_lib {
        let lib_lm = format!(
            "# {name} library module\n\nfn prefix_msg(who: str) -> str:\n    return \"Hello\"\n\npub fn greet(who: str) -> str:\n    return f\"{{prefix_msg(who)}}, {{who}}!\"\n"
        );
        let test_lm = format!(
            "import {safe_ident}\n\n@test\nfn test_greet():\n    assert({safe_ident}.greet(\"Lumen\") == \"Hello, Lumen!\")\n"
        );
        let example_lm = format!(
            "import {safe_ident}\n\nfn main():\n    print({safe_ident}.greet(\"world\"))\n"
        );
        let readme = format!(
            "# {name}\n\nA Lumen library package.\n\n## Test\n\n```sh\nlumen test --all-backends\n```\n\n## Usage\n\n```lumen\nimport {safe_ident}\nprint({safe_ident}.greet(\"Lumen\"))\n```\n"
        );
        write("src/lib.lm", &lib_lm);
        write(&format!("tests/{safe_ident}_test.lm"), &test_lm);
        write("examples/demo.lm", &example_lm);
        write("README.md", &readme);
    } else {
        let main_lm = format!(
            "fn greet(who: str) -> str:\n    return f\"Hello, {{who}}!\"\n\nfn main():\n    print(greet(\"{name}\"))\n"
        );
        let test_lm = "@test\nfn test_smoke():\n    assert(1 + 1 == 2)\n";
        let readme = format!(
            "# {name}\n\nRun via interpreter:\n\n```sh\nlumen run\n```\n\nRun tests:\n\n```sh\nlumen test\n```\n\nBuild native binary:\n\n```sh\nlumen build -o {name}.exe\n```\n"
        );
        write("src/main.lm", &main_lm);
        write("tests/main_test.lm", test_lm);
        write("README.md", &readme);
    }

    let kind_lbl = if is_lib { "library package" } else { "project" };
    if dir == std::path::Path::new(".") {
        println!("Initialized Lumen {kind_lbl} '{name}' in current directory.");
    } else {
        println!("Created Lumen {kind_lbl} '{name}' in {}/", dir.display());
    }
    println!(
        "Next:  {}`lumen test`",
        if dir == std::path::Path::new(".") {
            String::new()
        } else {
            format!("cd {name} && ")
        }
    );
}

pub(super) fn scaffold_desktop(dir: &std::path::Path, name: &str) {
    if dir == Path::new(".") {
        let mut entries = std::fs::read_dir(dir)
            .unwrap_or_else(|e| fatal(&format!("error: cannot read current directory: {e}")));
        if entries.next().is_some() {
            fatal("error: current directory must be empty");
        }
    } else {
        if dir.exists() {
            fatal(&format!("error: '{}' already exists", dir.display()));
        }
        if let Err(e) = std::fs::create_dir_all(dir) {
            fatal(&format!("error: cannot create '{}': {e}", dir.display()));
        }
    }

    let project_dir = if dir == Path::new(".") {
        std::env::current_dir()
            .unwrap_or_else(|e| fatal(&format!("error: cannot resolve current directory: {e}")))
    } else {
        dir.to_path_buf()
    };
    let display_name = project_dir
        .file_name()
        .and_then(std::ffi::OsStr::to_str)
        .unwrap_or(name);
    let source_name = display_name
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
        .replace('\r', "\\r");
    let slug: String = display_name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    let slug = slug.trim_matches('-');
    let package_name = if slug.is_empty() { "desktop-app" } else { slug };
    let app_id = format!("org.lumen.app-{package_name}");
    let source = include_str!("../../../examples/desktop/main.lm").replace("Lumen Notes", &source_name);
    let linux_ui = include_str!("../../../examples/desktop/linux/ui.lm")
        .replace("org.lumen.desktop.app", &app_id);
    let windows_ui = include_str!("../../../examples/desktop/windows/ui.lm");
    let notes_app = include_str!("../../../examples/desktop/shared/notes_app.lm")
        .replace("Lumen Notes", &source_name);
    let readme = include_str!("../../templates/desktop/README.md").replace("{{name}}", display_name);
    let manifest =
        include_str!("../../templates/desktop/lumen.toml").replace("{{name}}", package_name);

    let write = |rel: &str, contents: &str| {
        let path = dir.join(rel);
        if let Some(parent) = path.parent() {
            if let Err(e) = std::fs::create_dir_all(parent) {
                fatal(&format!("error: cannot create {}: {e}", parent.display()));
            }
        }
        if let Err(e) = std::fs::write(&path, contents) {
            fatal(&format!("error: cannot write {}: {e}", path.display()));
        }
    };

    write("lumen.toml", &manifest);
    write(".gitignore", "*.exe\n*.s\n*_rt.c\nlumen_modules/\n");
    write("README.md", &readme);
    write("src/main.lm", &source);
    write("src/linux/ui.lm", &linux_ui);
    write("src/windows/ui.lm", windows_ui);
    write("src/shared/notes_app.lm", &notes_app);
    write(
        "packaging/README.md",
        include_str!("../../../examples/desktop/packaging/README.md"),
    );
    write(
        "packaging/linux/icon.svg",
        include_str!("../../../examples/desktop/packaging/linux/icon.svg"),
    );
    write(
        "packaging/linux/lumen.desktop.in",
        include_str!("../../../examples/desktop/packaging/linux/lumen.desktop.in"),
    );
    write(
        "packaging/linux/package.sh",
        include_str!("../../../examples/desktop/packaging/linux/package.sh"),
    );
    write(
        "packaging/windows/package.ps1",
        include_str!("../../../examples/desktop/packaging/windows/package.ps1"),
    );
    write(
        "docs/desktop-ui.md",
        include_str!("../../../docs/lumen/desktop-ui.md"),
    );
    write(
        "docs/desktop-ui-audit.md",
        include_str!("../../../docs/lumen/desktop-ui-audit.md"),
    );
    write(
        "docs/smoke-test.md",
        include_str!("../../../examples/desktop/SMOKE_TEST.md"),
    );

    if dir == std::path::Path::new(".") {
        println!("Initialized Lumen desktop project '{display_name}' in current directory.");
    } else {
        println!(
            "Created Lumen desktop project '{name}' in {}/",
            dir.display()
        );
    }
    let build_command = if cfg!(windows) {
        format!("lumen build src/main.lm --windows-gui -o \"{display_name}.exe\"")
    } else {
        format!("lumen build src/main.lm -o \"{display_name}\"")
    };
    println!(
        "Next:  {}",
        if dir == std::path::Path::new(".") {
            build_command
        } else {
            format!("cd \"{name}\" && {build_command}")
        }
    );
}
