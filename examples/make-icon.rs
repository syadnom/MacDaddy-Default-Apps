//! Draws the app icon: `cargo run --example make-icon -- <folder.iconset>`.
//! `scripts/make-icon.sh` turns the result into `assets/AppIcon.icns`.

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("The icon can only be drawn on macOS.");
}

#[cfg(target_os = "macos")]
fn main() {
    let folder = std::env::args()
        .nth(1)
        .expect("usage: make-icon <folder.iconset>");
    for points in [16, 32, 128, 256, 512] {
        draw::png(points, &format!("{folder}/icon_{points}x{points}.png"));
        draw::png(
            points * 2,
            &format!("{folder}/icon_{points}x{points}@2x.png"),
        );
    }
}

#[cfg(target_os = "macos")]
mod draw {
    use objc2::AnyThread;
    use objc2_app_kit::*;
    use objc2_foundation::*;

    fn rgb(hex: u32) -> objc2::rc::Retained<NSColor> {
        let part = |shift: u32| f64::from((hex >> shift) & 0xff) / 255.0;
        NSColor::colorWithSRGBRed_green_blue_alpha(part(16), part(8), part(0), 1.0)
    }

    fn at(x: f64, y: f64) -> NSPoint {
        NSPoint::new(x, y)
    }

    fn rect(x: f64, y: f64, w: f64, h: f64) -> NSRect {
        NSRect::new(at(x, y), NSSize::new(w, h))
    }

    fn shadow(blur: f64, drop: f64) {
        let shadow = NSShadow::new();
        shadow.setShadowColor(Some(&NSColor::colorWithWhite_alpha(0.0, 0.28)));
        shadow.setShadowBlurRadius(blur);
        shadow.setShadowOffset(NSSize::new(0.0, -drop));
        shadow.set();
    }

    pub fn png(pixels: isize, path: &str) {
        let rep = unsafe {
            NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
                NSBitmapImageRep::alloc(), std::ptr::null_mut(), pixels, pixels, 8, 4, true, false,
                NSDeviceRGBColorSpace, 0, 0,
            )
        }
        .expect("bitmap");
        let context = NSGraphicsContext::graphicsContextWithBitmapImageRep(&rep).expect("context");
        NSGraphicsContext::saveGraphicsState_class();
        NSGraphicsContext::setCurrentContext(Some(&context));
        // Draw on Apple's 1024-point icon grid.
        let scale = NSAffineTransform::new();
        scale.scaleBy(pixels as f64 / 1024.0);
        scale.concat();
        icon();
        NSGraphicsContext::restoreGraphicsState_class();
        let data = unsafe {
            rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &NSDictionary::new())
        }
        .expect("png");
        assert!(
            data.writeToFile_atomically(&NSString::from_str(path), true),
            "can't write {path}"
        );
    }

    fn icon() {
        let tile = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(
            rect(100.0, 100.0, 824.0, 824.0),
            186.0,
            186.0,
        );
        NSGradient::initWithStartingColor_endingColor(
            NSGradient::alloc(),
            &rgb(0x5E5CE6),
            &rgb(0x32ADE6),
        )
        .expect("gradient")
        .drawInBezierPath_angle(&tile, 60.0);

        // Page with a folded corner.
        let (l, b, r, t, fold, c) = (312.0, 236.0, 712.0, 796.0, 130.0, 44.0);
        let page = NSBezierPath::new();
        page.moveToPoint(at(l + c, b));
        page.lineToPoint(at(r - c, b));
        page.curveToPoint_controlPoint1_controlPoint2(
            at(r, b + c),
            at(r - c * 0.45, b),
            at(r, b + c * 0.45),
        );
        page.lineToPoint(at(r, t - fold));
        page.lineToPoint(at(r - fold, t));
        page.lineToPoint(at(l + c, t));
        page.curveToPoint_controlPoint1_controlPoint2(
            at(l, t - c),
            at(l + c * 0.45, t),
            at(l, t - c * 0.45),
        );
        page.lineToPoint(at(l, b + c));
        page.curveToPoint_controlPoint1_controlPoint2(
            at(l + c, b),
            at(l, b + c * 0.45),
            at(l + c * 0.45, b),
        );
        page.closePath();
        NSGraphicsContext::saveGraphicsState_class();
        shadow(36.0, 14.0);
        NSColor::whiteColor().setFill();
        page.fill();
        NSGraphicsContext::restoreGraphicsState_class();

        let corner = NSBezierPath::new();
        corner.moveToPoint(at(r, t - fold));
        corner.lineToPoint(at(r - fold + 30.0, t - fold));
        corner.curveToPoint_controlPoint1_controlPoint2(
            at(r - fold, t - fold + 30.0),
            at(r - fold + 12.0, t - fold),
            at(r - fold, t - fold + 12.0),
        );
        corner.lineToPoint(at(r - fold, t));
        corner.closePath();
        rgb(0xC9D6F2).setFill();
        corner.fill();

        rgb(0xD5DDEE).setFill();
        for (y, w) in [(622.0, 170.0), (540.0, 264.0), (458.0, 200.0)] {
            NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(
                rect(380.0, y, w, 34.0),
                17.0,
                17.0,
            )
            .fill();
        }

        // The one app that opens it.
        let badge = NSBezierPath::bezierPathWithOvalInRect(rect(560.0, 188.0, 260.0, 260.0));
        NSGraphicsContext::saveGraphicsState_class();
        shadow(28.0, 10.0);
        rgb(0x30C35A).setFill();
        badge.fill();
        NSGraphicsContext::restoreGraphicsState_class();
        let check = NSBezierPath::new();
        check.moveToPoint(at(632.0, 316.0));
        check.lineToPoint(at(674.0, 272.0));
        check.lineToPoint(at(750.0, 364.0));
        check.setLineWidth(34.0);
        check.setLineCapStyle(NSLineCapStyle::Round);
        check.setLineJoinStyle(NSLineJoinStyle::Round);
        NSColor::whiteColor().setStroke();
        check.stroke();
    }
}
