//! En Windows: ícono del `.exe` y manifiesto (`asInvoker`, para que Windows no
//! pida permisos de administrador por adivinar que es un instalador).

fn main() {
    println!("cargo:rerun-if-changed=../assets/phonemic.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let mut res = winresource::WindowsResource::new();
    res.set_icon("../assets/phonemic.ico")
        .set("ProductName", "PhoneMic")
        .set("FileDescription", "PhoneMic: el micrófono del celular en el PC")
        .set_manifest(
            r#"<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <trustInfo xmlns="urn:schemas-microsoft-com:asm.v3">
    <security>
      <requestedPrivileges>
        <requestedExecutionLevel level="asInvoker" uiAccess="false"/>
      </requestedPrivileges>
    </security>
  </trustInfo>
  <application xmlns="urn:schemas-microsoft-com:asm.v3">
    <windowsSettings>
      <dpiAware xmlns="http://schemas.microsoft.com/SMI/2005/WindowsSettings">true/pm</dpiAware>
      <dpiAwareness xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">PerMonitorV2</dpiAwareness>
    </windowsSettings>
  </application>
</assembly>"#,
        );
    if let Err(e) = res.compile() {
        panic!("no se pudo incrustar el ícono/manifiesto de Windows: {e}");
    }
}
