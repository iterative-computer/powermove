// Extracted from v1.2.0 apps/desktop/src/renderer/src/kernel/install.ts.
import {
  CHANNELS_3D,
  local3D,
  parent3D,
  world3D,
  is3DLayer,
  perspectiveAmount,
  planeMatrix,
  projectPoint,
  inversePlane,
  planeContains,
} from "../reference/legacy/core/space-3d";
import {
  ASSET_DRAG_MIME,
  FX_DRAG_MIME,
  writeAssetDrag,
  hasAssetDrag,
  hasFileDrag,
  hasMediaDrag,
  readAssetDrag,
  hasFxDrag,
  readFxDrag,
  applyFxDrop,
} from "./drop";
import {
  findPanel,
  hasPanel,
  removePanel,
  insertPanel,
  hidePanel,
  restorePanel,
} from "./layout-model";
const EMPTY_AFFINE = [1, 0, 0, 1, 0, 0],
  EMPTY_MAT3 = [1, 0, 0, 0, 1, 0, 0, 0, 1],
  EMPTY_MAT4 = [1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1];
export function makeAnim(PM) {
  const emptyErrors = new WeakMap();
  return {
    ev: (layer, key, time) => PM?.ev?.(layer, key, time) ?? null,
    evP: (layer, prop, time, key) => PM?.evP?.(layer, prop, time, key) ?? null,
    active: (layer, time) => !!PM?.active?.(layer, time),
    findProp: (layer, key) => PM?.findProp?.(layer, key) ?? null,
    allProps: (layer) => PM?.allProps?.(layer) ?? [],
    hasKeyAt: (layer, prop, time) => PM?.hasKeyAt?.(layer, prop, time) ?? null,
    setKey: (...args) => PM?.setKey?.(...args) ?? null,
    setKeyOn: (...args) => PM?.setKeyOn?.(...args) ?? null,
    removeKey: (prop, key) => PM?.removeKey?.(prop, key),
    applyEaseTo: (keys, name) => PM?.applyEaseTo?.(keys, name),
    wouldCycle: (layer, parentId) => !!PM?.wouldCycle?.(layer, parentId),
    resolveContent: (...args) => PM?.resolveContent?.(...args) ?? args[0].d,
    get expressionErrors() {
      return PM?.expressionErrors ?? emptyErrors;
    },
    version: () => Number(PM?.animVersion?.() ?? 0),
    touch: () => PM?.touch?.(),
    worldMatrix: (layer, time) =>
      PM?.worldMatrix?.(layer, time) ?? [...EMPTY_AFFINE],
    localMatrix: (layer, time) =>
      PM?.localMatrix?.(layer, time) ?? [...EMPTY_AFFINE],
    transformParentMatrix: (...args) =>
      PM?.transformParentMatrix?.(...args) ?? [...EMPTY_AFFINE],
    mul: (left, right) => PM?.mul?.(left, right) ?? [...EMPTY_AFFINE],
  };
}
export function makeModel(PM) {
  return {
    P: (...args) =>
      PM?.P?.(...args) ?? {
        v: args[0],
        kf: [],
        expr: null,
        ...(args[1] ?? {}),
      },
    get CH() {
      return PM?.CH ?? {};
    },
    KF: (...args) => PM?.KF?.(...args),
    get BLENDS() {
      return PM?.BLENDS ?? [];
    },
    get TYPE_META() {
      return PM?.TYPE_META ?? {};
    },
    get MASK_SHAPES() {
      return PM?.MASK_SHAPES ?? [];
    },
    mkLayer: (...args) => PM?.mkLayer?.(...args),
    mkMask: (...args) => PM?.mkMask?.(...args),
    mkProject: (...args) => PM?.mkProject?.(...args),
    cloneLayer: (layer) => PM?.cloneLayer?.(layer),
    normalizeFill: (value, fallback) => PM?.normalizeFill?.(value, fallback),
    layerDefinition: (id) => PM?.layerDefinition?.(id),
    curComp: () => PM?.curComp?.() ?? PM?.proj,
    layer: (id) => PM?.L?.(id) ?? null,
    byName: (name) => PM?.byName?.(name) ?? null,
  };
}
export function makeSelection(PM) {
  const empty = { layers: [], keys: [], chan: null };
  const current = () => PM?.sel ?? empty;
  return {
    get: current,
    layers: () => current().layers,
    first: () => PM?.firstSel?.() ?? null,
    keys: () => current().keys,
    chan: () => current().chan,
    set: (partial) => {
      if (!PM?.sel) return;
      const before = {
        ...PM.sel,
        layers: [...(PM.sel.layers ?? [])],
        keys: [...(PM.sel.keys ?? [])],
      };
      Object.assign(PM.sel, partial);
      PM?.hist?.selection?.(before, PM.sel);
      PM?.bus?.emit?.("sel");
      PM?.invalidate?.();
    },
    select: (ids, add) => PM?.selectLayers?.(ids, add),
    resolveSelectedKeys: () => PM?.resolveSelectedKeys?.() ?? [],
    get keySelectionActive() {
      return !!PM?.TL?.keySelectionActive;
    },
    set keySelectionActive(value) {
      if (PM?.TL) PM.TL.keySelectionActive = value;
    },
  };
}
export function makeGroups(PM) {
  return {
    ancestors: (...args) => PM?.groupAncestors?.(...args) ?? [],
    transformRoots: (ids) => PM?.transformRoots?.(ids) ?? [],
    bounds: (group, time) => PM?.groupBounds?.(group, time) ?? null,
    span: (group) => PM?.groupSpan?.(group) ?? { from: 0, dur: 0 },
    expand: (ids) => PM?.expandGroups?.(ids) ?? [...ids],
    normalizeStack: () => PM?.normalizeStack?.(),
    moveToGroup: (ids, target) =>
      PM?.moveToGroup?.(ids, target) ?? { ids: [...ids], group: target },
  };
}
export function makeTransport(PM) {
  const emptyPerf = { fps: 0, ms: 0, drops: 0, budget: 0, auto: false };
  return {
    time: () => Number(PM?.time ?? 0),
    setTime: (...args) => PM?.setTime?.(...args),
    play: () => PM?.play?.(),
    pause: () => PM?.pause?.(),
    toggle: () => PM?.toggle?.(),
    playing: () => !!PM?.playing,
    step: (frames) => PM?.step?.(frames),
    get quality() {
      return Number(PM?.quality ?? 0);
    },
    set quality(value) {
      PM.quality = value;
    },
    get perf() {
      return PM?.perf ?? emptyPerf;
    },
    invalidate: (...args) => PM?.invalidate?.(...args),
    get previewResolution() {
      return PM?.previewResolution ?? null;
    },
    set previewResolution(value) {
      if (PM.setPreviewResolution && value != null)
        PM.setPreviewResolution(value);
      else PM.previewResolution = value;
    },
  };
}
export function makeMedia(PM) {
  const emptyFonts = {
    bundled: [],
    system: [],
    families: [],
    setSystemFamilies: (_values) => {},
    options: (current) => (current ? [current] : []),
    ensure: async (_family, _weight) => {},
  };
  return {
    timing: {
      isTimed: (layer) => !!PM?.MediaTiming?.isTimed?.(layer),
      rate: (layer) => Number(PM?.MediaTiming?.rate?.(layer) ?? 1),
      earliestStart: (layer) =>
        Number(PM?.MediaTiming?.earliestStart?.(layer) ?? layer.from ?? 0),
      startPatch: (layer, nextFrom) =>
        PM?.MediaTiming?.startPatch?.(layer, nextFrom) ?? null,
      endPatch: (layer, cut) => PM?.MediaTiming?.endPatch?.(layer, cut) ?? null,
    },
    importFiles: (...args) =>
      PM?.importFiles?.(...args) ?? Promise.resolve(undefined),
    commandForAsset: (...args) => PM?.commandForAsset?.(...args),
    audio: {
      drawWaveform: (...args) => !!PM?.Audio?.drawWaveform?.(...args),
    },
    assets: {
      get: (id) => PM?.assets?.get?.(id),
      add: (...args) =>
        PM?.assets?.add?.(...args) ?? Promise.resolve(undefined),
      kind: (file) => PM?.assetKind?.(file) ?? null,
    },
    get fonts() {
      return PM?.Fonts ?? emptyFonts;
    },
  };
}
export function makeRender(PM) {
  return {
    gl: {
      bounds: (layer, time) => PM?.GL?.bounds?.(layer, time) ?? null,
      pick: (x, y, time, options) =>
        PM?.GL?.pick?.(x, y, time, options) ?? null,
      init: (...args) => !!PM?.GL?.init?.(...args),
      resize: (...args) => !!PM?.GL?.resize?.(...args),
      compileError: (key) => PM?.GL?.compileError?.(key) ?? null,
      get previewViewport() {
        return PM?.GL?.previewViewport ?? null;
      },
      get context() {
        return PM?.GL?.gl ?? null;
      },
    },
    raster: (...args) => PM?.raster?.(...args) ?? null,
    textLayout: (layer, time) =>
      PM?.textCaretLayout?.(layer, time ?? PM?.time ?? 0) ?? null,
    renderFrameTo: (...args) => PM?.renderFrameTo?.(...args),
    snapshot: (...args) => PM?.Export?.snapshot?.(...args) ?? "",
  };
}
export function makeUIState(PM) {
  return {
    timelineVersion: () => Number(PM?.UIState?.timelineVersion?.() ?? 0),
    getLayerCollapsed: (layer) => !!PM?.UIState?.getLayerCollapsed?.(layer),
    setLayerCollapsed: (layer, collapsed) =>
      !!PM?.UIState?.setLayerCollapsed?.(layer, collapsed),
    getGroupCollapsed: (layer) => !!PM?.UIState?.getGroupCollapsed?.(layer),
    setGroupCollapsed: (layer, collapsed) =>
      !!PM?.UIState?.setGroupCollapsed?.(layer, collapsed),
    getKeyHandles: (key) => PM?.UIState?.getKeyHandles?.(key) ?? null,
    setKeyHandles: (key, patch) =>
      PM?.UIState?.setKeyHandles?.(key, patch) ?? null,
    getFxOpen: (effect) => !!PM?.UIState?.getFxOpen?.(effect),
    setFxOpen: (effect, open) => !!PM?.UIState?.setFxOpen?.(effect, open),
    getReveal: (layer) => PM?.UIState?.getReveal?.(layer) ?? null,
    setReveal: (layer, keys) => PM?.UIState?.setReveal?.(layer, keys) ?? null,
    getShaderMeta: (layer) => PM?.UIState?.getShaderMeta?.(layer) ?? null,
    setShaderMeta: (layer, patch) =>
      PM?.UIState?.setShaderMeta?.(layer, patch) ?? null,
  };
}
export function makeDnd(PM) {
  return {
    ASSET_MIME: ASSET_DRAG_MIME,
    FX_MIME: FX_DRAG_MIME,
    startAssetDrag: writeAssetDrag,
    get mediaDrag() {
      return PM?.mediaDrag ?? null;
    },
    set mediaDrag(value) {
      PM.mediaDrag = value;
    },
    hasAssetDrag,
    hasFileDrag,
    hasMediaDrag,
    readAssetDrag,
    hasFxDrag,
    readFxDrag,
    applyFxDrop: (payload, layerId, edge) =>
      applyFxDrop(payload, layerId, edge, PM),
  };
}
export function makeWorkspace(PM) {
  const current = () => PM?.WS?.current ?? null;
  const mutate = (...args) => PM?.WS?.mutate?.(...args);
  return {
    current,
    mutate: (...args) => mutate(args[0], ...args.slice(1)),
    hasPanel: (id) => {
      const workspace = current();
      return !!workspace && hasPanel(workspace, id);
    },
    addPanel: (id, dock = "right", index) => {
      mutate((workspace) => {
        removePanel(workspace, id);
        workspace.hiddenPanels = (workspace.hiddenPanels ?? []).filter(
          (item) => item.id !== id,
        );
        insertPanel(workspace, { id }, dock, index);
      });
    },
    movePanel: (id, dock, index) => {
      let moved = false;
      mutate((workspace) => {
        const found = findPanel(workspace, id);
        if (!found) return;
        const from = found.dock.panels.indexOf(found.spec);
        if (found.dock.id === dock && from === index) return;
        const spec = { ...found.spec };
        removePanel(workspace, id);
        insertPanel(workspace, spec, dock, index);
        workspace.hiddenPanels = (workspace.hiddenPanels ?? []).filter(
          (item) => item.id !== id,
        );
        moved = true;
      });
      return moved;
    },
    removePanel: (id) => void mutate((workspace) => removePanel(workspace, id)),
    hidePanel: (id) => {
      let hidden = false;
      mutate((workspace) => {
        hidden = hidePanel(workspace, id);
      });
      return hidden;
    },
    restorePanel: (id) => {
      let restored = false;
      mutate((workspace) => {
        restored = restorePanel(workspace, id);
      });
      return restored;
    },
    refresh: (id) => PM?.Layout?.refresh?.(id),
  };
}
export function makeUtil(PM) {
  return {
    round: (...args) =>
      Number(PM?.round?.(...args) ?? Number(args[0].toFixed(args[1] ?? 2))),
    clamp: (value, min, max) =>
      Number(
        PM?.clamp?.(value, min, max) ?? Math.max(min, Math.min(max, value)),
      ),
    lerp: (from, to, amount) =>
      Number(PM?.lerp?.(from, to, amount) ?? from + (to - from) * amount),
    snapF: (time, fps) =>
      Number(PM?.snapF?.(time, fps) ?? Math.round(time * fps) / fps),
    tc: (...args) => String(PM?.tc?.(...args) ?? args[0]),
    parseTc: (...args) => PM?.parseTc?.(...args) ?? null,
    uid: (...args) =>
      String(
        PM?.uid?.(...args) ??
          `${args[0] ?? "l"}-${Math.random().toString(36).slice(2)}`,
      ),
    hex2rgb: (hex) => PM?.hex2rgb?.(hex) ?? [],
    rgb2hex: (red, green, blue) =>
      String(PM?.rgb2hex?.(red, green, blue) ?? ""),
  };
}
export function makeEase(PM) {
  return {
    nameOf: (easeOut, easeIn) =>
      String(PM?.Ease?.nameOf?.(easeOut, easeIn) ?? "custom"),
    get PRESETS() {
      return PM?.Ease?.PRESETS ?? {};
    },
  };
}
export function makeSpace3D(PM) {
  const attempt = (fn, fallback) => {
    try {
      return fn();
    } catch {
      return fallback;
    }
  };
  return {
    CHANNELS_3D,
    local3D: (layer, time) =>
      attempt(() => local3D(PM, layer, time), [...EMPTY_MAT4]),
    parent3D: (...args) =>
      attempt(() => parent3D(PM, ...args), [...EMPTY_MAT4]),
    world3D: (...args) => attempt(() => world3D(PM, ...args), [...EMPTY_MAT4]),
    is3DLayer: (layer) => attempt(() => is3DLayer(PM, layer), false),
    perspectiveAmount: (layer, time) =>
      attempt(() => perspectiveAmount(PM, layer, time), 0.001),
    planeMatrix: (...args) =>
      attempt(() => planeMatrix(PM, ...args), [...EMPTY_MAT3]),
    projectPoint,
    inversePlane,
    planeContains: (layer, time, x, y, bounds) =>
      attempt(() => planeContains(PM, layer, time, x, y, bounds), false),
  };
}
