//! The glow's Core Animation layers.
use super::*;
use foreign_types::ForeignType;
use objc2::{rc::Retained, runtime::AnyObject};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGBitmapContextCreateImage, CGColorSpace, CGImage, CGImageAlphaInfo,
    CGImageByteOrderInfo,
};
use objc2_foundation::{NSNumber, NSPoint, NSRect, NSSize, NSString};
use objc2_quartz_core::{
    CABasicAnimation, CALayer, CAMediaTiming, CASpringAnimation, CATransaction,
};
use pm_design::motion::Spring;

/// The layers: a container at the bottom of the viewer's clipping root
/// (under the picture), holding the four corners.
struct Layers {
    root: Retained<CALayer>,
    container: Retained<CALayer>,
    corners: [Retained<CALayer>; 4],
    bounds: NSSize,
    texture: Option<Texture>,
    glow: Cell<Option<AgentGlow>>,
}

#[derive(Default)]
pub struct Glow {
    pub trigger: Trigger,
    /// A window's tick loop is running.
    ticking: bool,
    layers: Option<Layers>,
    look: Option<Look>,
    /// When the last fade out ends: then the layers hide.
    off_at: Option<Instant>,
    /// The picture layers carrying the surround as their background while
    /// the glow is up (a zoom stages one under the one on screen), and that
    /// colour.
    backed: Vec<metal::MetalLayer>,
    backed_colour: u32,
}

impl Glow {
    /// Whether it still needs ticks: an edit, or a fade finishing.
    pub fn busy(&self) -> bool {
        self.trigger.engaged() || self.off_at.is_some()
    }

    /// Applies `look` to the layers under the viewer's picture. While an
    /// edit is under way (`warm`) the layers and their texture are made
    /// ahead, so the fade starts with the glow ready. Returns a texture to
    /// make (off the main thread) when there is none for this size yet.
    pub fn show(
        &mut self,
        look: Look,
        warm: bool,
        host: &pm_shell::Host,
        glow: &AgentGlow,
        reduce_motion: bool,
        now: Instant,
    ) -> Option<Texture> {
        let shown = self.look.is_some_and(|l| l != Look::Off);
        if look == Look::Off && !shown && !warm {
            // Faded out (or never shown): hidden, still, texture freed.
            if self.off_at.is_none_or(|at| now >= at) {
                self.off_at = None;
                self.rest();
            }
            return None;
        }
        if self.layers.is_none() {
            self.layers = Some(Layers::new(host)?);
        }
        self.back(&host.viewer_layer(), host.tokens.viewer_surround());
        let layers = self.layers.as_mut()?;
        let wanted = layers.layout(glow);
        let missing = wanted.filter(|t| layers.texture != Some(*t));
        if layers.texture.is_none() || look == Look::Off && !shown {
            return missing;
        }
        let previous = self.look.replace(look);
        if previous != Some(look) {
            let (to, spring) = match look {
                Look::On => (1., glow.fade_in),
                Look::Off => (0., glow.fade_out),
                Look::Hidden => (0., glow.hide),
            };
            if look == Look::On {
                layers.container.setHidden(false);
            }
            let reduced = reduce_motion.then_some(glow.reduced);
            let ends = layers.fade(to, spring, reduced);
            self.off_at = (to == 0.).then(|| now + ends);
        }
        missing
    }

    /// A texture made for `texture` arrived.
    pub fn texture(&mut self, texture: Texture, pixels: &[u8]) {
        let Some(layers) = &mut self.layers else {
            return;
        };
        if layers.texture == Some(texture) || layers.wanted() != Some(texture) {
            return;
        }
        if let Some(image) = image(pixels, texture.pixels) {
            layers.texture = Some(texture);
            CATransaction::begin();
            CATransaction::setDisableActions(true);
            for corner in &layers.corners {
                let contents: &AnyObject =
                    unsafe { &*(&*image as *const CGImage).cast::<AnyObject>() };
                unsafe { corner.setContents(Some(contents)) };
            }
            CATransaction::commit();
        }
    }

    /// While the glow is up, the picture layer draws the surround as its own
    /// background (under its pixels, in its own frame): a transparent
    /// composition shows the surround there, as it does without the glow,
    /// never the glow. Also for a layer staged for zoom or pan, at once.
    pub fn back(&mut self, picture: &metal::MetalLayer, surround: u32) {
        if self.layers.is_none() {
            return;
        }
        if self.backed_colour != surround {
            self.unback();
            self.backed_colour = surround;
        }
        // Layers that left the viewer are let go.
        self.backed
            .retain(|layer| picture_layer(layer).superlayer().is_some());
        if self.backed.iter().any(|l| l.as_ptr() == picture.as_ptr()) {
            return;
        }
        let colour = crate::playhead::colour(surround, 1.);
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        picture_layer(picture).setBackgroundColor(Some(&colour));
        CATransaction::commit();
        self.backed.push(picture.clone());
    }
    fn unback(&mut self) {
        if self.backed.is_empty() {
            return;
        }
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        for layer in self.backed.drain(..) {
            picture_layer(&layer).setBackgroundColor(None);
        }
        CATransaction::commit();
    }

    /// Fully off: hidden, still, its texture released.
    fn rest(&mut self) {
        self.unback();
        let Some(layers) = &mut self.layers else {
            return;
        };
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        layers.container.setHidden(true);
        layers.container.removeAllAnimations();
        for corner in &layers.corners {
            corner.removeAllAnimations();
            unsafe { corner.setContents(None) };
        }
        CATransaction::commit();
        layers.texture = None;
        self.look = None;
    }
}

impl Drop for Layers {
    fn drop(&mut self) {
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        self.container.removeFromSuperlayer();
        CATransaction::commit();
    }
}

impl Layers {
    fn new(host: &pm_shell::Host) -> Option<Self> {
        let view = host.viewer_view();
        let root = view.layer()?;
        // Only over a clipping root that holds the picture: never on the
        // Metal layer itself (the standalone shell's), which would put the
        // glow over the image.
        let metal = host.viewer_layer().as_ptr() as *const AnyObject;
        if std::ptr::eq(Retained::as_ptr(&root).cast::<AnyObject>(), metal) {
            return None;
        }
        let scale = view.window().map_or(2., |w| w.backingScaleFactor());
        let container = CALayer::new();
        let corners = [(); 4].map(|_| {
            let corner = CALayer::new();
            corner.setContentsScale(scale);
            container.addSublayer(&corner);
            corner
        });
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        container.setOpacity(0.);
        container.setHidden(true);
        container.setFrame(root.bounds());
        // kCALayerWidthSizable | kCALayerHeightSizable.
        unsafe {
            let _: () = objc2::msg_send![&*container, setAutoresizingMask: 2u32 | 16u32];
        }
        // At the bottom: the picture and everything over it stay above.
        root.insertSublayer_atIndex(&container, 0);
        CATransaction::commit();
        Some(Self {
            root,
            container,
            corners,
            bounds: NSSize::new(0., 0.),
            texture: None,
            glow: Cell::new(None),
        })
    }

    fn wanted(&self) -> Option<Texture> {
        self.texture_for(self.bounds)
    }
    fn texture_for(&self, size: NSSize) -> Option<Texture> {
        let glow = self.glow.get()?;
        if size.width < 1. || size.height < 1. {
            return None;
        }
        let side = corner_side(size.width, size.height, &glow);
        let scale = self.corners[0].contentsScale();
        // Whole 16-pixel steps: a small resize keeps its texture.
        let pixels = ((side * scale / 16.).ceil() * 16.) as usize;
        Some(Texture {
            pixels,
            color: glow.color,
            ember: glow.ember,
            peak: glow.peak,
        })
    }

    /// Places the corners for the root's size; the texture that size wants.
    fn layout(&mut self, glow: &AgentGlow) -> Option<Texture> {
        self.glow.set(Some(*glow));
        let size = self.root.bounds().size;
        if size != self.bounds {
            self.bounds = size;
            let side = corner_side(size.width, size.height, glow);
            CATransaction::begin();
            CATransaction::setDisableActions(true);
            self.container
                .setFrame(NSRect::new(NSPoint::new(0., 0.), size));
            for (corner, [x, y]) in self.corners.iter().zip(corners(size)) {
                corner.setBounds(NSRect::new(NSPoint::new(0., 0.), NSSize::new(side, side)));
                corner.setPosition(NSPoint::new(x, y));
            }
            CATransaction::commit();
        }
        self.texture_for(size)
    }

    /// Fades the container to `to` from where it shows now, on `spring`
    /// (Reduce Motion: a plain fade of `reduced` s). Returns its length.
    fn fade(&self, to: f32, spring: Spring, reduced: Option<f64>) -> Duration {
        // SAFETY: read on the main thread, as Core Animation requires.
        let shown = unsafe { self.container.presentationLayer() };
        let from = shown.map_or(self.container.opacity(), |p| p.opacity());
        let key = NSString::from_str("pm.glow.fade");
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        self.container.setOpacity(to);
        let length = if let Some(length) = reduced {
            let a = CABasicAnimation::animationWithKeyPath(Some(&NSString::from_str("opacity")));
            unsafe {
                a.setFromValue(Some(&NSNumber::new_f32(from)));
                a.setToValue(Some(&NSNumber::new_f32(to)));
            }
            a.setDuration(length);
            self.container.addAnimation_forKey(&a, Some(&key));
            length
        } else {
            let a = CASpringAnimation::animationWithKeyPath(Some(&NSString::from_str("opacity")));
            a.setMass(1.);
            a.setStiffness(spring.stiffness as f64);
            a.setDamping(spring.damping as f64);
            unsafe {
                a.setFromValue(Some(&NSNumber::new_f32(from)));
                a.setToValue(Some(&NSNumber::new_f32(to)));
            }
            let length = a.settlingDuration();
            a.setDuration(length);
            self.container.addAnimation_forKey(&a, Some(&key));
            length
        };
        CATransaction::commit();
        Duration::from_secs_f64(length)
    }
}

fn picture_layer(layer: &metal::MetalLayer) -> &CALayer {
    // SAFETY: a CAMetalLayer is a CALayer, alive as long as `layer`.
    unsafe { &*(layer.as_ptr() as *const CALayer) }
}

/// Which way each corner sits from the centre (Core Animation's y is up):
/// bottom-left, bottom-right, top-left, top-right.
const CORNER_SIGNS: [[f64; 2]; 4] = [[-1., -1.], [1., -1.], [-1., 1.], [1., 1.]];
fn corners(size: NSSize) -> [[f64; 2]; 4] {
    CORNER_SIGNS.map(|[sx, sy]| {
        [
            if sx < 0. { 0. } else { size.width },
            if sy < 0. { 0. } else { size.height },
        ]
    })
}

/// An sRGB CGImage of premultiplied RGBA `pixels`, `size` square.
fn image(pixels: &[u8], size: usize) -> Option<impl std::ops::Deref<Target = CGImage>> {
    if size == 0 || pixels.len() != size * size * 4 {
        return None;
    }
    let mut copy = pixels.to_vec();
    let space = CGColorSpace::with_name(Some(unsafe { objc2_core_graphics::kCGColorSpaceSRGB }))?;
    // The buffer outlives the context; the image copies it.
    let context = unsafe {
        CGBitmapContextCreate(
            copy.as_mut_ptr().cast(),
            size,
            size,
            8,
            size * 4,
            Some(&space),
            CGImageAlphaInfo::PremultipliedLast.0 | CGImageByteOrderInfo::Order32Big.0,
        )
    }?;
    CGBitmapContextCreateImage(Some(&context))
}

impl crate::session::Controller {
    /// A new revision of this window's project: an agent script's write to
    /// the composition the viewer shows starts (or feeds) the glow.
    pub(crate) fn agent_glow_published(
        &mut self,
        previous: Option<&pm_kernel::Published>,
        p: &pm_kernel::Published,
        cx: &mut gpui::Context<Self>,
    ) {
        let Some(since) = previous
            .filter(|old| old.snapshot.doc_id == p.snapshot.doc_id)
            .map(pm_kernel::Published::revision)
        else {
            return;
        };
        let viewed = p.snapshot.open_comp();
        let wrote = p
            .changes
            .iter()
            .rev()
            .take_while(|c| c.revision > since)
            .any(|c| c.doc_id == p.snapshot.doc_id && writes_viewed(c, viewed.as_deref()));
        if !wrote {
            return;
        }
        self.agent_glow.trigger.write(Instant::now(), scripts());
        if self.agent_glow.trigger.engaged() && !self.agent_glow.ticking {
            self.agent_glow.ticking = true;
            cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(TICK).await;
                    let Ok((busy, texture)) = this.update(cx, |v, _| v.agent_glow_tick()) else {
                        return;
                    };
                    if let Some(texture) = texture {
                        let pixels = cx
                            .background_executor()
                            .spawn(async move {
                                blob(texture.pixels, texture.color, texture.ember, texture.peak)
                            })
                            .await;
                        let _ = this.update(cx, |v, _| v.agent_glow.texture(texture, &pixels));
                    }
                    if !busy {
                        let _ = this.update(cx, |v, _| v.agent_glow.ticking = false);
                        return;
                    }
                }
            })
            .detach();
        }
    }

    /// One look at the inputs: scripts, and the person's drag, scrub or
    /// playback. Reads only this controller's own state (never another
    /// entity mid-update). `false` once there is nothing left to do.
    fn agent_glow_tick(&mut self) -> (bool, Option<Texture>) {
        let quiet = is_pressed() || self.builtins.scrubbing || self.running();
        let now = Instant::now();
        let host = self.host.borrow();
        let tokens = &host.tokens;
        let glow = tokens.agent_glow();
        let look = self.agent_glow.trigger.tick(now, scripts(), quiet, &glow);
        let warm = self.agent_glow.trigger.engaged();
        let reduce_motion = tokens.accessibility.reduce_motion;
        let texture = self
            .agent_glow
            .show(look, warm, &host, &glow, reduce_motion, now);
        (self.agent_glow.busy(), texture)
    }
}
