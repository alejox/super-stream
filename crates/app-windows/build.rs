//! Recursos del .exe de Windows: el icono (el id 1 es el que GPUI pone en la
//! ventana y la barra de tareas) y la información de versión que enseñan el
//! Explorador y el instalador. El manifiesto lo pone GPUI.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let manifest_dir = std::path::PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let icon = manifest_dir.join("../../resources/windows/SuperStream.ico");
    println!("cargo:rerun-if-changed={}", icon.display());
    let icon = icon.canonicalize().unwrap_or(icon);

    let version = std::env::var("CARGO_PKG_VERSION").unwrap();
    let number = |name: &str| std::env::var(name).ok().and_then(|v| v.parse::<u16>().ok()).unwrap_or(0);
    let (major, minor, patch) =
        (number("CARGO_PKG_VERSION_MAJOR"), number("CARGO_PKG_VERSION_MINOR"), number("CARGO_PKG_VERSION_PATCH"));
    // Las rutas del .rc van entre comillas como cadenas de C.
    let icon_path = icon.display().to_string().replace('\\', "\\\\");
    let rc = format!(
        r#"#pragma code_page(65001)
1 ICON "{icon_path}"

1 VERSIONINFO
FILEVERSION {major},{minor},{patch},0
PRODUCTVERSION {major},{minor},{patch},0
FILEOS 0x40004
FILETYPE 0x1
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904B0"
    BEGIN
      VALUE "CompanyName", "alejox"
      VALUE "FileDescription", "Super Stream"
      VALUE "FileVersion", "{version}"
      VALUE "InternalName", "superstream"
      VALUE "LegalCopyright", "© 2026 alejox. GPL-3.0. Based on Midulive by midudev."
      VALUE "OriginalFilename", "SuperStream.exe"
      VALUE "ProductName", "Super Stream"
      VALUE "ProductVersion", "{version}"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x409, 1200
  END
END
"#
    );
    let out = std::path::PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("superstream-resources.rc");
    std::fs::write(&out, rc).expect("no se pudo escribir superstream-resources.rc");
    embed_resource::compile(&out, embed_resource::NONE).manifest_optional().unwrap();
}
