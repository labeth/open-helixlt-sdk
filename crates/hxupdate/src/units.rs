// ENGMODEL-OWNER-UNIT: FU-SDK-HXUPDATE
//! The one unit to talk to among the attached devices ([`crate::usb::Identity`]), and the wait for
//! the rescue image (PROTOCOL.md §4b). Nothing is opened here, and tests give the device list.

use std::time::Duration;

use crate::usb::{Found, Identity};

/// The one unit in `l`. Unrecognized devices are never it, and named if there is nothing else.
// TRLC-LINKS: REQ-SDK-514
pub fn only_unit(l: &[Found]) -> Result<Found, String> {
    let units: Vec<&Found> = l
        .iter()
        .filter(|f| f.identity != Identity::Unclear)
        .collect();
    match (units.as_slice(), l) {
        ([one], _) => Ok((*one).clone()),
        ([], []) => Err("no unit attached".into()),
        ([], [other, ..]) => Err(format!(
            "no unit attached. There is an {other}: its strings are {:?} / {:?} and its release \
             {:04x}, so it is neither the vendor firmware nor this project's. It was not opened",
            other.shown.maker.as_deref().unwrap_or("-"),
            other.shown.product.as_deref().unwrap_or("-"),
            other.shown.version
        )),
        _ => Err("more than one unit attached: connect only one".into()),
    }
}

/// Time between two looks at the device list while waiting.
pub const WAIT_STEP: Duration = Duration::from_millis(250);

/// Wait until the rescue image is the one unit attached, at most `limit`. After power-on it offers
/// its service for 60 s only, so the user starts the tool first and then switches the unit on.
/// `list` reads the device list and `pause` waits (both given, so that tests need neither). A unit
/// with the vendor firmware does not end the wait: it may be about to be power-cycled.
// TRLC-LINKS: REQ-SDK-514
pub fn wait_for_rescue(
    limit: Duration,
    mut list: impl FnMut() -> Result<Vec<Found>, String>,
    mut pause: impl FnMut(Duration),
) -> Result<Found, String> {
    let mut waited = Duration::ZERO;
    loop {
        let seen = list();
        let why = match &seen {
            Ok(l) => match only_unit(l) {
                Ok(f) if f.identity == Identity::Rescue => return Ok(f),
                Ok(f) => format!("only a {f} is attached"),
                // the rescue image and another unit: never a guess
                Err(e) if l.iter().any(|f| f.identity == Identity::Rescue) => return Err(e),
                Err(e) => e,
            },
            Err(e) => format!("the device list cannot be read: {e}"),
        };
        if waited >= limit {
            return Err(format!(
                "the rescue image did not appear within {} s ({why}). It offers its service for \
                 60 s after power-on: start this command first, then switch the unit off and on",
                limit.as_secs()
            ));
        }
        pause(WAIT_STEP);
        waited = waited.saturating_add(WAIT_STEP);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::usb::{
        Shown, OWN_ID, OWN_MAKER, OWN_PRODUCT, OWN_UPDATE_MODE, PID, RESCUE_PRODUCT, VID,
    };

    fn found(id: (u16, u16), version: u16, strings: (&str, &str)) -> Found {
        let s = |x: &str| (!x.is_empty()).then(|| x.to_string());
        let shown = Shown {
            id,
            version,
            maker: s(strings.0),
            product: s(strings.1),
            serial: None,
        };
        Found::new("1", 5, shown).unwrap()
    }

    fn rescue() -> Found {
        found(OWN_ID, OWN_UPDATE_MODE, (OWN_MAKER, RESCUE_PRODUCT))
    }

    fn vendor() -> Found {
        found((VID, PID), 0x0380, ("", ""))
    }

    // TRLC-LINKS: REQ-SDK-514
    #[test]
    fn one_unit_or_none() {
        let other = found(OWN_ID, 0x0100, ("A maker", "A toy"));
        assert_eq!(only_unit(&[rescue()]), Ok(rescue()));
        assert_eq!(only_unit(&[other.clone(), vendor()]), Ok(vendor()));
        assert!(only_unit(&[]).unwrap_err().contains("no unit"));
        let e = only_unit(&[other]).unwrap_err();
        assert!(e.contains("A toy") && e.contains("not opened"), "{e}");
        let e = only_unit(&[rescue(), vendor()]).unwrap_err();
        assert!(e.contains("connect only one"), "{e}");
    }

    // TRLC-LINKS: REQ-SDK-514
    #[test]
    fn waiting_for_the_rescue_image() {
        let run = |script: Vec<Result<Vec<Found>, String>>, secs| {
            let mut it = script.into_iter();
            let mut last = Ok(Vec::new());
            let mut pauses = 0u32;
            let r = wait_for_rescue(
                Duration::from_secs(secs),
                || {
                    if let Some(x) = it.next() {
                        last = x;
                    }
                    last.clone()
                },
                |_| pauses += 1,
            );
            (r, pauses)
        };
        // the vendor firmware, a list that fails, nothing, then the rescue image
        let seq = vec![
            Ok(vec![vendor()]),
            Err("busy".into()),
            Ok(vec![]),
            Ok(vec![rescue()]),
        ];
        assert_eq!(run(seq, 60), (Ok(rescue()), 3));
        assert_eq!(run(vec![Ok(vec![rescue()])], 0), (Ok(rescue()), 0));
        // it ends, and says what was there
        let (r, n) = run(vec![Ok(vec![vendor()])], 2);
        let e = r.unwrap_err();
        assert_eq!(n, 8);
        assert!(
            e.contains("within 2 s") && e.contains("vendor firmware"),
            "{e}"
        );
        // our whole firmware in update mode is not the rescue image
        let whole = found(OWN_ID, OWN_UPDATE_MODE, (OWN_MAKER, OWN_PRODUCT));
        let e = run(vec![Ok(vec![whole])], 1).0.unwrap_err();
        assert!(e.contains("this project's firmware"), "{e}");
        // two units: never a guess
        let (r, n) = run(vec![Ok(vec![rescue(), vendor()])], 60);
        assert!(r.unwrap_err().contains("connect only one") && n == 0);
    }
}
