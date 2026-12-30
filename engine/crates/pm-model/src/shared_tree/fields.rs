//! Every field of a project, and where it may go.
//!
//! A record lists the members the app writes. A member no record names stays
//! on this Mac and is reported, so nothing leaves by accident. Adding a
//! member here lets it travel: decide what it can hold before you do.
//! Changing how a member that already travels is written, or adding one, is a
//! new [`FORMAT`](super::FORMAT) once a version that shares projects is out.

/// Where a value may go.
#[derive(Debug)]
pub enum Rule {
    /// Shared as it is: the app's own value, or what the person typed.
    Share,
    /// Data the app only carries (an extension's, an effect's values): shared
    /// whole, except a string that names a place on this Mac.
    Open,
    /// A constant, or a channel (`{ v, kf, expr }`) of typed values.
    Prop,
    /// [`Rule::Prop`] whose values are [`Rule::Open`].
    OpenProp,
    /// One record.
    Of(&'static Record),
    /// An object of values by id or name.
    Map(&'static Rule),
    /// A list. `id` names the member its records are told apart by.
    List {
        id: Option<&'static str>,
        of: &'static Rule,
    },
    /// Stays on this Mac.
    Mac,
    /// Stays on this Mac, and comes back only while these members of the same
    /// record say what they said: a path belongs to the file they describe.
    MacWhile(&'static [&'static str]),
}

/// The members of one kind of object.
#[derive(Debug)]
pub struct Record {
    /// What a report calls it.
    pub name: &'static str,
    /// What each member may do. A name ending in a dot stands for every member that starts with it.
    pub fields: &'static [(&'static str, Rule)],
}

impl Record {
    pub fn rule(&self, key: &str) -> Option<&'static Rule> {
        self.fields
            .iter()
            .find(|(name, _)| *name == key || name.ends_with('.') && key.starts_with(name))
            .map(|(_, rule)| rule)
    }
}

/// What the person deleted, old notes and undo history: these never leave this
/// Mac wherever they turn up, inside an extension's data too.
pub const PRIVATE: [&str; 5] = [
    "nativeCaptionArchive",
    "nativeHistoryArchive",
    "native3dHistoryArchive",
    "nativeLegacyMediaArchive",
    "nativeMemoryArchive",
];

use Rule::*;

const fn keyed(of: &'static Rule) -> Rule {
    List { id: Some("id"), of }
}

const fn list(of: &'static Rule) -> Rule {
    List { id: None, of }
}

/// The project itself. `comps`, `assets`, `comments` and
/// `nativeMediaVersions` are files of their own.
pub static PROJECT: Record = Record {
    name: "project",
    fields: &[
        ("id", Share),
        ("name", Share),
        ("created", Share),
        ("color", Share),
        ("colorDepth", Share),
        ("params", Open),
        ("notes", Mac),
        ("library", Of(&LIBRARY)),
        ("exportDefaults", Of(&EXPORT)),
        ("assetFolders", Map(&Of(&FOLDER))),
        ("render3d", Share),
        ("requiresEngine", Share),
        ("minReaderVersion", Share),
        ("agentStarters", Share),
        ("compId", Mac),
        ("revision", Mac),
        ("edits", Mac),
        ("memory", Mac),
        ("memoryEnabled", Mac),
        ("nativeMemoryArchive", Mac),
        ("native3dHistoryVersion", Mac),
        ("native3dHistoryIssue", Mac),
        ("native3dHistoryArchive", Mac),
        ("media", Mac),
        // Which versions of its history it holds here.
        ("pulled", Mac),
        ("merged", Mac),
        ("restored", Mac),
        // Which versions of its extensions it loads.
        ("loads", Mac),
        // The switch of branches that put it in place.
        ("crossed", Mac),
    ],
};

static EXPORT: Record = Record {
    name: "project.exportDefaults",
    fields: &[
        ("alpha", Share),
        ("audio", Share),
        ("bitrate", Share),
        ("format", Share),
        ("fps", Share),
        ("fpsChosen", Share),
        ("mblur", Share),
        ("quality", Share),
        ("range", Share),
        ("scale", Share),
    ],
};

static FOLDER: Record = Record {
    name: "folder",
    fields: &[
        ("id", Share),
        ("name", Share),
        ("parent", Share),
        ("link", Mac),
    ],
};

static LIBRARY: Record = Record {
    name: "library",
    fields: &[
        ("sections", keyed(&Of(&SECTION))),
        ("looks", Open),
        ("version", Share),
    ],
};

static SECTION: Record = Record {
    name: "library.section",
    fields: &[
        ("id", Share),
        ("name", Share),
        ("description", Share),
        ("layers", keyed(&Of(&LAYER))),
        ("thumb", Share),
        ("at", Share),
        ("tags", Share),
        ("dur", Share),
        ("w", Share),
        ("h", Share),
        ("versions", keyed(&Of(&SECTION))),
    ],
};

/// One composition. Its `layers` are files of their own, and its `id` is its
/// file's.
pub static COMP: Record = Record {
    name: "composition",
    fields: &[
        ("name", Share),
        ("w", Share),
        ("h", Share),
        ("fps", Share),
        ("fpsRational", Share),
        ("dur", Share),
        ("bg", Share),
        ("backgroundFill", Of(&FILL)),
        ("markers", keyed(&Of(&MARKER))),
        ("work", Share),
        ("shutter", Share),
        ("audioGain", Prop),
        ("audioLimit", Share),
        ("audioFx", keyed(&Of(&EFFECT))),
        ("audioSampleRate", Share),
        ("studioQuality", Open),
        ("motionBlurSamples", Share),
        ("folder", Share),
        ("created", Share),
        ("params", Open),
        ("notes", Mac),
        ("exportDefaults", Of(&EXPORT)),
        ("library", Of(&LIBRARY)),
        ("comps", Map(&Of(&NESTED))),
        ("assets", Map(&Of(&ASSET))),
        ("colorDepth", Share),
        ("revision", Mac),
        ("edits", Mac),
        ("memory", Mac),
        ("memoryEnabled", Mac),
        ("nativeMemoryArchive", Mac),
    ],
};

/// A composition inside another's own `comps`, which old projects can hold.
static NESTED: Record = Record {
    name: "composition",
    fields: &[
        ("id", Share),
        ("name", Share),
        ("w", Share),
        ("h", Share),
        ("fps", Share),
        ("dur", Share),
        ("bg", Share),
        ("backgroundFill", Of(&FILL)),
        ("layers", keyed(&Of(&LAYER))),
        ("markers", keyed(&Of(&MARKER))),
        ("work", Share),
        ("shutter", Share),
        ("created", Share),
        ("params", Open),
    ],
};

static MARKER: Record = Record {
    name: "marker",
    fields: &[
        ("id", Share),
        ("t", Share),
        ("time", Share),
        ("dur", Share),
        ("duration", Share),
        ("name", Share),
        ("label", Share),
        ("note", Share),
        ("color", Share),
    ],
};

static FILL: Record = Record {
    name: "fill",
    fields: &[
        ("type", Share),
        ("angle", Prop),
        ("stops", keyed(&Of(&STOP))),
        ("color", Prop),
    ],
};

static STOP: Record = Record {
    name: "fill.stop",
    fields: &[
        ("id", Share),
        ("color", Prop),
        ("position", Prop),
        ("opacity", Prop),
    ],
};

pub static LAYER: Record = Record {
    name: "layer",
    fields: &[
        ("id", Share),
        ("type", Share),
        ("name", Share),
        ("from", Share),
        ("dur", Share),
        ("on", Prop),
        ("lock", Share),
        ("shy", Share),
        ("solo", Share),
        ("color", Share),
        ("blend", Prop),
        ("mblur", Prop),
        ("group", Share),
        ("track", Share),
        ("parent", Share),
        ("matteSource", Share),
        ("cutFrom", Share),
        ("matteMode", Prop),
        ("scaleLinked", Share),
        ("threeD", Share),
        ("compat", Share),
        ("effectSpace", Share),
        ("groupSpace", Share),
        ("parentSpace", Share),
        ("continuousRaster", Share),
        ("separateDimensions", Share),
        ("editLink", Share),
        ("followPath", Of(&FOLLOW)),
        ("smartControls", Open),
        ("labelColor", Share),
        ("audioRole", Share),
        // What each mod keeps with the layer.
        ("ext", Open),
        ("locked_intent", Share),
        ("p", Map(&Prop)),
        ("fx", keyed(&Of(&EFFECT))),
        ("audioFx", keyed(&Of(&EFFECT))),
        ("masks", keyed(&Of(&MASK))),
        ("transitionIn", Of(&TRANSITION)),
        ("transitionOut", Of(&TRANSITION)),
        ("d", Of(&CONTENT)),
        ("native3dArchive", Of(&ARCHIVE_3D)),
        ("native3dUpgradeIssue", Open),
        ("native3dUpgradeDiagnostic", Mac),
        ("collapsed", Mac),
    ],
};

/// The layer a 3D upgrade started from, kept so the upgrade can run again.
static ARCHIVE_3D: Record = Record {
    name: "layer.native3dArchive",
    fields: &[("version", Share), ("source", Of(&LAYER))],
};

static TRANSITION: Record = Record {
    name: "transition",
    fields: &[
        ("type", Share),
        ("dur", Share),
        ("p", Map(&OpenProp)),
        ("missing", Share),
        ("ease", Share),
        ("paired", Share),
        ("offset", Share),
    ],
};

static EFFECT: Record = Record {
    name: "effect",
    fields: &[
        ("id", Share),
        ("type", Share),
        ("name", Share),
        ("on", Prop),
        ("open", Share),
        ("missing", Share),
        ("p", Map(&OpenProp)),
        ("params", Map(&OpenProp)),
        // What it reads: a layer, a path or an asset, by id.
        ("inputs", Share),
        ("data", Open),
        ("version", Share),
    ],
};

static MASK: Record = Record {
    name: "mask",
    fields: &[
        ("id", Share),
        ("name", Share),
        ("shape", Share),
        ("mode", Share),
        ("on", Prop),
        ("inverted", Share),
        ("path", Of(&PATH)),
        ("p", Map(&Prop)),
    ],
};

/// A legacy path whose vertices are channels.
static PATH: Record = Record {
    name: "path",
    fields: &[
        ("id", Share),
        ("name", Share),
        ("parent", Share),
        ("vertices", keyed(&Of(&VERTEX))),
        ("p", Map(&Prop)),
        ("fillPaint", Of(&PAINT)),
        ("strokePaint", Of(&PAINT)),
        ("strokeStyle", Of(&STROKE)),
        ("fillGroup", Share),
        ("fillRule", Share),
    ],
};

static PAINT: Record = Record {
    name: "paint",
    fields: &[
        ("kind", Share),
        ("color", Prop),
        ("opacity", Prop),
        ("x1", Prop),
        ("y1", Prop),
        ("x2", Prop),
        ("y2", Prop),
        ("radius", Prop),
        ("focalX", Prop),
        ("focalY", Prop),
        ("stops", Prop),
        ("transform", Share),
    ],
};

static STROKE: Record = Record {
    name: "stroke style",
    fields: &[
        ("cap", Prop),
        ("join", Prop),
        ("miterLimit", Prop),
        ("align", Prop),
        ("dashArray", Prop),
        ("dashOffset", Prop),
    ],
};

/// Trim, repeat and the other steps of a shape.
static SHAPE_ANIMATOR: Record = Record {
    name: "shape.animator",
    fields: &[
        ("id", Share),
        ("kind", Share),
        ("enabled", Prop),
        ("start", Prop),
        ("end", Prop),
        ("offset", Prop),
        ("mode", Prop),
        ("amount", Prop),
        ("join", Prop),
        ("miterLimit", Prop),
        ("size", Prop),
        ("detail", Prop),
        ("speed", Prop),
        ("correlation", Prop),
        ("seed", Prop),
        ("radius", Prop),
        ("ridges", Prop),
        ("smooth", Prop),
        ("angle", Prop),
        ("centerX", Prop),
        ("centerY", Prop),
        ("copies", Prop),
        ("x", Prop),
        ("y", Prop),
        ("rotation", Prop),
        ("scale", Prop),
        ("fadeStart", Prop),
        ("fadeEnd", Prop),
        ("delayFrames", Prop),
        ("pathId", Share),
        ("legacyNative", Share),
    ],
};

static FOLLOW: Record = Record {
    name: "followPath",
    fields: &[
        ("layerId", Share),
        ("pathId", Share),
        ("progress", Prop),
        ("orient", Prop),
    ],
};

static VERTEX: Record = Record {
    name: "path.vertex",
    fields: &[("id", Share), ("p", Map(&Prop))],
};

/// What a layer of any type holds in `d`.
static CONTENT: Record = Record {
    name: "layer.d",
    fields: &[
        // Size and look.
        ("w", Prop),
        ("h", Prop),
        ("color", Prop),
        ("radius", Prop),
        ("independentCorners", Share),
        ("radiusTL", Prop),
        ("radiusTR", Prop),
        ("radiusBR", Prop),
        ("radiusBL", Prop),
        ("smoothing", Prop),
        ("backdrop", Open),
        // Text.
        ("text", Prop),
        ("font", Prop),
        ("weight", Prop),
        ("size", Prop),
        ("italic", Prop),
        ("align", Prop),
        ("leading", Prop),
        ("tracking", Prop),
        ("paragraph", Share),
        ("textCase", Share),
        ("boxWidth", Prop),
        ("boxHeight", Prop),
        ("fontAnchorBounds", Share),
        ("sizeAnchorBounds", Share),
        ("fontAxis.", Prop),
        ("animators", keyed(&Of(&ANIMATOR))),
        ("styles", keyed(&Of(&STYLE_RANGE))),
        // Shapes.
        ("shape", Share),
        ("points", Prop),
        ("stroke", Prop),
        ("strokeColor", Prop),
        ("fill", Of(&FILL)),
        ("fillEnabled", Prop),
        ("fillPaint", Of(&PAINT)),
        ("strokePaint", Of(&PAINT)),
        ("strokeStyle", Of(&STROKE)),
        ("fillRule", Share),
        ("compound", Share),
        ("paths", keyed(&Of(&PATH))),
        ("shapeAnimators", keyed(&Of(&SHAPE_ANIMATOR))),
        ("shapeStackEdited", Share),
        ("followPath", Of(&FOLLOW)),
        ("viewerHandles", Share),
        // Imported SVG.
        ("svgSource", Share),
        ("svgSourceAsset", Share),
        ("svgWidth", Share),
        ("svgHeight", Share),
        ("svgWarnings", Open),
        ("svgId", Share),
        ("importNotes", Open),
        // Footage and sound.
        ("asset", Share),
        // What older projects call it.
        ("assetId", Share),
        ("fit", Share),
        ("trim", Prop),
        ("speed", Prop),
        ("pitch", Share),
        ("timeRemap", Prop),
        ("sourceTime", Prop),
        ("embeddedAudio", Share),
        ("audioMuted", Share),
        // The layer its sound was put on.
        ("detachedAudio", Share),
        ("audioGain", Prop),
        ("audioFadeIn", Prop),
        ("audioFadeOut", Prop),
        ("gain", Prop),
        ("fadeIn", Prop),
        ("fadeOut", Prop),
        ("alwaysOriginal", Share),
        // Nested compositions.
        ("comp", Share),
        ("keepFrameRate", Share),
        ("keepRendered", Share),
        // Captions.
        ("cues", keyed(&Of(&CUE))),
        ("style", Open),
        ("language", Share),
        ("model", Open),
        ("source", Open),
        ("nativeCaptionArchive", Mac),
        // Shaders and extensions.
        ("code", Share),
        ("uniforms", Map(&OpenProp)),
        ("definition", Share),
        ("version", Share),
        ("params", Map(&OpenProp)),
        ("data", Open),
        ("extrusion", Open),
        ("modeling", Open),
        ("studio3d", Open),
        ("linkedSceneBezier", Open),
    ],
};

static ANIMATOR: Record = Record {
    name: "text.animator",
    fields: &[
        ("id", Share),
        ("name", Share),
        ("p", Map(&Prop)),
        ("enabled", Prop),
        ("mode", Share),
        ("unit", Share),
        ("order", Share),
        ("seed", Prop),
        ("direction", Share),
        ("easing", Share),
        ("timing", Share),
        ("shape", Share),
        ("unitOffset", Share),
        ("unitTotal", Share),
    ],
};

static STYLE_RANGE: Record = Record {
    name: "text.style",
    fields: &[
        ("id", Share),
        ("start", Share),
        ("end", Share),
        ("p", Map(&Prop)),
    ],
};

static CUE: Record = Record {
    name: "caption",
    fields: &[
        ("id", Share),
        ("start", Share),
        ("end", Share),
        ("text", Share),
        ("speaker", Share),
        ("words", Open),
        ("style", Open),
    ],
};

/// `{ v, kf, expr }`.
pub static CHANNEL: Record = Record {
    name: "channel",
    fields: &[
        ("v", Share),
        (
            "kf",
            List {
                id: Some("i"),
                of: &Of(&KEY),
            },
        ),
        ("expr", Share),
        ("legacyShape", Share),
        ("legacyVertices", Share),
    ],
};

static KEY: Record = Record {
    name: "keyframe",
    fields: &[
        ("i", Share),
        ("t", Share),
        ("v", Share),
        ("e", Share),
        ("inInterp", Share),
        ("outInterp", Share),
        ("inEase", Share),
        ("outEase", Share),
        ("autoBezier", Share),
        ("continuous", Share),
        ("spring", Share),
        ("eo", Share),
        ("ei", Share),
        ("hold", Share),
        ("morph", Share),
        ("paired", Share),
        ("ease", Share),
    ],
};

/// [`CHANNEL`] with values the app only carries.
pub static OPEN_CHANNEL: Record = Record {
    name: "channel",
    fields: &[
        ("v", Open),
        (
            "kf",
            List {
                id: Some("i"),
                of: &Of(&OPEN_KEY),
            },
        ),
        ("expr", Share),
    ],
};

static OPEN_KEY: Record = Record {
    name: "keyframe",
    fields: &[
        ("i", Share),
        ("t", Share),
        ("v", Open),
        ("e", Share),
        ("inInterp", Share),
        ("outInterp", Share),
        ("inEase", Share),
        ("outEase", Share),
        ("autoBezier", Share),
        ("continuous", Share),
        ("spring", Share),
        ("eo", Share),
        ("ei", Share),
        ("hold", Share),
        ("morph", Share),
        ("paired", Share),
        ("ease", Share),
    ],
};

/// What says an asset is still the same file.
const SAME_FILE: Rule = MacWhile(&["fingerprint", "originalVersion", "size"]);

pub static ASSET: Record = Record {
    name: "asset",
    fields: &[
        ("id", Share),
        ("name", Share),
        ("kind", Share),
        ("type", Share),
        ("mime", Share),
        ("mimeType", Share),
        ("format", Share),
        ("size", Share),
        ("dur", Share),
        ("w", Share),
        ("h", Share),
        ("fps", Share),
        ("channels", Share),
        ("sampleRate", Share),
        ("hasAudio", Share),
        ("audioDur", Share),
        ("audioStreams", Open),
        ("timing", Open),
        ("interpret", Open),
        ("cameraLog", Open),
        ("videoColor", Open),
        ("imageSequence", Open),
        ("editablePaths", Share),
        ("layerDefinition", Open),
        ("folder", Share),
        ("fingerprint", Share),
        ("storageKey", Open),
        ("storage", Open),
        ("originalVersion", Share),
        ("persisted", Share),
        ("playbackProxy", Open),
        ("playbackProxyVersion", Open),
        ("poster", Open),
        ("revision", Share),
        ("triangles", Share),
        ("vertices", Share),
        ("native3dSources", Open),
        ("native3dBounds", Open),
        ("native3dMaterials", Open),
        ("native3dSourceFormat", Share),
        ("ext", Open),
        ("sourcePath", SAME_FILE),
        ("sourceFile", SAME_FILE),
        ("path", SAME_FILE),
        ("link", SAME_FILE),
    ],
};

/// A viewer comment. `account` is the id of the account that wrote a message,
/// `visitor` a name given by someone without one, and `commit` the version of
/// the project the message was made on.
pub static COMMENT: Record = Record {
    name: "comment",
    fields: &[
        ("id", Share),
        ("comp", Share),
        ("t", Share),
        ("status", Share),
        ("box", Share),
        ("layer", Share),
        ("anchor", Share),
        // The part of the app it is on, in place of the picture.
        ("interface", Open),
        ("ink", Share),
        ("createdAt", Share),
        ("updatedAt", Share),
        ("resolvedAt", Share),
        ("resolvedBy", Share),
        ("resolvedByAccount", Share),
        ("messages", keyed(&Of(&MESSAGE))),
        ("files", list(&Of(&COMMENT_FILE))),
    ],
};

static MESSAGE: Record = Record {
    name: "comment.message",
    fields: &[
        ("id", Share),
        ("author", Share),
        ("name", Share),
        ("account", Share),
        ("visitor", Share),
        ("commit", Share),
        ("text", Share),
        ("at", Share),
    ],
};

static COMMENT_FILE: Record = Record {
    name: "comment.file",
    fields: &[
        ("name", Share),
        ("type", Share),
        ("note", Share),
        ("messageId", Share),
        ("sha256", Share),
        ("length", Share),
        ("path", MacWhile(&["name", "type", "sha256"])),
    ],
};

/// `nativeMediaVersions`, cut to the originals in use before it is read.
pub static MEDIA_VERSIONS: Record = Record {
    name: "media version",
    fields: &[
        ("version", Share),
        ("originals", Map(&Of(&ORIGINAL))),
        ("baselines", Map(&Of(&BASELINE))),
        // Asked only to undo, and never in a tree.
        ("owners", Mac),
    ],
};

static ORIGINAL: Record = Record {
    name: "media version.original",
    fields: &[("sha256", Share), ("length", Share), ("mime", Share)],
};

static BASELINE: Record = Record {
    name: "media version.baseline",
    fields: &[
        ("descriptor", Of(&ASSET)),
        ("original", Share),
        ("unavailable", Share),
    ],
};
