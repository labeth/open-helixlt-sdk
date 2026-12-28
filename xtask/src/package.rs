// ENGMODEL-OWNER-UNIT: FU-SDK-XTASK
//! Development update package from the template images (spec 01, via hxpkg): records 0/1 =
//! host.img, 2 = dsp.ldr, 3 = panel.hdr.bin, 4–15 = placeholders. hxpkg's `placeholder` lint
//! makes such a package an error for a unit (it would overwrite assets, presets and the IR
//! table), so it is for the simulator only.
use crate::{Ctx, Image};
use hxpkg::{archive::parse_version, devpkg, package::Stream};

/// Package version of the template build.
pub const VERSION: &str = "0.1.0";

// TRLC-LINKS: REQ-SDK-031
fn read(ctx: &Ctx, n: &str) -> Result<Vec<u8>, String> {
    let p = ctx.out.join(n);
    std::fs::read(&p).map_err(|e| format!("{}: {e}", p.display()))
}

// TRLC-LINKS: REQ-SDK-031
pub fn build(ctx: &Ctx) -> Result<Vec<Image>, String> {
    let e = |e: hxpkg::Error| e.to_string();
    let v = parse_version(VERSION).map_err(e)?;
    let (host, dsp, panel) = (
        read(ctx, "host.img")?,
        read(ctx, "dsp.ldr")?,
        read(ctx, "panel.hdr.bin")?,
    );
    let (pkg, report) = devpkg::build(
        v,
        &devpkg::Images {
            host: &host,
            dsp: &dsp,
            panel: &panel,
        },
    )
    .map_err(e)?;
    for f in &report.findings {
        println!("package: {f}");
    }
    let bytes = pkg.to_bytes(Some(Stream::Level(9))).map_err(e)?;
    let path = ctx.out.join("dev.hxf");
    std::fs::write(&path, bytes).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(vec![Image {
        name: "package",
        path,
    }])
}
