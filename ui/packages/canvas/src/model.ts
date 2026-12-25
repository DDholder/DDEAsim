import type {
  CanvasViewState,
  ComponentDecl,
  ConnectionDecl,
  ConnectionEndpoint,
  InstanceDecl,
  NodePlacement,
  Point,
  PortDecl,
  ProbeDecl,
  ProjectKind,
  SchematicDocument,
  ViewportState,
  WireViewLayout,
} from './types.js';

export const DEFAULT_GRID_SIZE = 20;

export const DEFAULT_VIEWPORT: ViewportState = {
  panX: 0,
  panY: 0,
  zoom: 1,
};

export function createDefaultView(partial?: Partial<CanvasViewState>): CanvasViewState {
  // 旧版 pan/zoom 和未来的布局扩展应能无损往返。已知的引用字段仍由下方逐项规范化。
  const { terminalLinks, openNets, voltageLinks, ...extensions } = partial ?? {};
  return {
    ...extensions,
    viewport: {
      ...partial?.viewport,
      panX: partial?.viewport?.panX ?? 0,
      panY: partial?.viewport?.panY ?? 0,
      zoom: partial?.viewport?.zoom ?? 1,
    },
    components: { ...(partial?.components ?? {}) },
    instances: { ...(partial?.instances ?? {}) },
    ports: { ...(partial?.ports ?? {}) },
    wires: { ...(partial?.wires ?? {}) },
    gridSize: partial?.gridSize ?? DEFAULT_GRID_SIZE,
    snapToGrid: partial?.snapToGrid ?? true,
    ...(partial?.dockLayout !== undefined ? { dockLayout: partial.dockLayout } : {}),
    ...(Array.isArray(terminalLinks) ? { terminalLinks: [...terminalLinks] } : {}),
    ...(Array.isArray(openNets) && openNets.length ? { openNets: [...openNets] } : {}),
    ...(partial?.splitNodes ? { splitNodes: { ...partial.splitNodes } } : {}),
    ...(Array.isArray(voltageLinks) ? { voltageLinks: [...voltageLinks] } : {}),
    ...(partial?.instruments !== undefined ? { instruments: partial.instruments } : {}),
    ...(partial?.controllerWiring && typeof partial.controllerWiring === 'object' ? { controllerWiring: { ...partial.controllerWiring } } : {}),
    ...(partial?.buckDrive !== undefined ? { buckDrive: { ...partial.buckDrive } } : {}),
  };
}

export function createEmptyDocument(
  kind: ProjectKind,
  projectId = kind === 'circuit' ? 'untitled-circuit' : 'untitled-control',
): SchematicDocument {
  return {
    schemaVersion: '1.0',
    interfaceVersion: '1.0',
    projectId,
    kind,
    clocks: [{ clockId: 'sample', period: 0.00001 }],
    ports: [],
    parameters: [],
    components: [],
    instances: [],
    pathOverrides: [],
    connections: [],
    probes: [],
    resources: [],
    view: createDefaultView(),
  };
}

export function ensureDocumentView(doc: SchematicDocument): SchematicDocument {
  const existing = doc.view;
  const view = createDefaultView(existing);

  const components = doc.components ?? [];
  for (let i = 0; i < components.length; i += 1) {
    const comp = components[i];
    if (!view.components[comp.id]) {
      const col = i % 4;
      const row = Math.floor(i / 4);
      view.components[comp.id] = {
        x: 120 + col * 200,
        y: 120 + row * 140,
        rotation: 0,
      };
    }
  }

  const instances = doc.instances ?? [];
  for (let i = 0; i < instances.length; i += 1) {
    const inst = instances[i];
    if (!view.instances[inst.instanceId]) {
      view.instances[inst.instanceId] = {
        x: 140 + (i % 3) * 240,
        y: 340 + Math.floor(i / 3) * 160,
        rotation: 0,
      };
    }
  }

  const ports = doc.ports ?? [];
  for (let i = 0; i < ports.length; i += 1) {
    const p = ports[i];
    if (!view.ports[p.portId]) {
      const isLeft = p.direction === 'input';
      view.ports[p.portId] = {
        x: isLeft ? 40 : 780,
        y: 120 + i * 90,
        rotation: 0,
      };
    }
  }

  return {
    ...doc,
    view,
  };
}

/**
 * Strips the top-level `view` property recursively or at top-level so content digests
 * never depend on layout coordinates, pan/zoom, wire waypoints, or dock state.
 */
export function stripView<T extends Record<string, unknown>>(doc: T): Omit<T, 'view'> {
  const copy: Record<string, unknown> = {};
  for (const key of Object.keys(doc)) {
    if (key === 'view') continue;
    copy[key] = doc[key];
  }
  return copy as Omit<T, 'view'>;
}

/**
 * Canonical sorted-key JSON serialization (without `view`) matching deterministic hashing rules.
 */
export function canonicalJson(value: unknown): string {
  if (value === null) return 'null';
  if (typeof value === 'boolean') return value ? 'true' : 'false';
  if (typeof value === 'number') {
    if (!Number.isFinite(value)) return 'null';
    return Object.is(value, -0) ? '0' : JSON.stringify(value);
  }
  if (typeof value === 'string') return JSON.stringify(value);
  if (Array.isArray(value)) {
    return `[${value.map((item) => canonicalJson(item)).join(',')}]`;
  }
  if (typeof value === 'object') {
    const obj = value as Record<string, unknown>;
    const keys = Object.keys(obj)
      .filter((k) => obj[k] !== undefined)
      .sort();
    const parts = keys.map((k) => `${JSON.stringify(k)}:${canonicalJson(obj[k])}`);
    return `{${parts.join(',')}}`;
  }
  return 'null';
}

// Synchronous pure-TS SHA-256 (UTF-8) so model digest comparison works synchronously in Node & browser.
const SHA256_K = new Uint32Array([
  0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
  0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
  0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
  0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
  0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
  0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
  0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
  0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
]);

function rotr(value: number, bits: number): number {
  return (value >>> bits) | (value << (32 - bits));
}

export function sha256Hex(text: string): string {
  const bytes = new TextEncoder().encode(text);
  const bitLen = bytes.length * 8;
  const paddedLen = Math.ceil((bytes.length + 9) / 64) * 64;
  const buf = new Uint8Array(paddedLen);
  buf.set(bytes);
  buf[bytes.length] = 0x80;
  const view = new DataView(buf.buffer);
  const high = Math.floor(bitLen / 0x100000000);
  const low = bitLen >>> 0;
  view.setUint32(paddedLen - 8, high, false);
  view.setUint32(paddedLen - 4, low, false);

  const h = new Uint32Array([
    0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
  ]);
  const w = new Uint32Array(64);

  for (let offset = 0; offset < paddedLen; offset += 64) {
    for (let i = 0; i < 16; i += 1) {
      w[i] = view.getUint32(offset + i * 4, false);
    }
    for (let i = 16; i < 64; i += 1) {
      const s0 = rotr(w[i - 15], 7) ^ rotr(w[i - 15], 18) ^ (w[i - 15] >>> 3);
      const s1 = rotr(w[i - 2], 17) ^ rotr(w[i - 2], 19) ^ (w[i - 2] >>> 10);
      w[i] = (w[i - 16] + s0 + w[i - 7] + s1) >>> 0;
    }
    let [a, b, c, d, e, f, g, hh] = h;
    for (let i = 0; i < 64; i += 1) {
      const S1 = rotr(e, 6) ^ rotr(e, 11) ^ rotr(e, 25);
      const ch = (e & f) ^ (~e & g);
      const temp1 = (hh + S1 + ch + SHA256_K[i] + w[i]) >>> 0;
      const S0 = rotr(a, 2) ^ rotr(a, 13) ^ rotr(a, 22);
      const maj = (a & b) ^ (a & c) ^ (b & c);
      const temp2 = (S0 + maj) >>> 0;
      hh = g;
      g = f;
      f = e;
      e = (d + temp1) >>> 0;
      d = c;
      c = b;
      b = a;
      a = (temp1 + temp2) >>> 0;
    }
    h[0] = (h[0] + a) >>> 0;
    h[1] = (h[1] + b) >>> 0;
    h[2] = (h[2] + c) >>> 0;
    h[3] = (h[3] + d) >>> 0;
    h[4] = (h[4] + e) >>> 0;
    h[5] = (h[5] + f) >>> 0;
    h[6] = (h[6] + g) >>> 0;
    h[7] = (h[7] + hh) >>> 0;
  }

  let hex = '';
  for (let i = 0; i < 8; i += 1) {
    hex += h[i].toString(16).padStart(8, '0');
  }
  return hex;
}

/**
 * Computes a deterministic SHA-256 digest of the structural model (`view` stripped).
 * Moving components, rotating glyphs, panning/zooming, or dragging wire waypoints
 * MUST NOT change this digest.
 */
export function computeModelDigest(doc: SchematicDocument): string {
  return sha256Hex(canonicalJson(stripView(doc)));
}

export function getConnectionId(conn: ConnectionDecl, index: number): string {
  if (typeof conn.id === 'string' && conn.id.trim().length > 0) {
    return conn.id;
  }
  return `${formatEndpointKey(conn.from)}->${formatEndpointKey(conn.to)}#${index}`;
}

export function formatEndpointKey(ep: ConnectionEndpoint): string {
  const owner = ep.componentId ? ep.componentId : ep.instanceId;
  return `${owner}:${ep.portId}`;
}

export function resolveNodePlacement(
  doc: SchematicDocument,
  ownerKind: 'component' | 'instance' | 'port',
  id: string,
): NodePlacement {
  const view = doc.view;
  if (!view) return { x: 100, y: 100, rotation: 0 };
  if (ownerKind === 'component') return view.components[id] ?? { x: 100, y: 100, rotation: 0 };
  if (ownerKind === 'instance') return view.instances[id] ?? { x: 100, y: 100, rotation: 0 };
  return view.ports[id] ?? { x: 40, y: 100, rotation: 0 };
}

export function withUpdatedView(
  doc: SchematicDocument,
  updater: (view: CanvasViewState) => CanvasViewState,
): SchematicDocument {
  const currentView = createDefaultView(doc.view);
  return {
    ...doc,
    view: updater(currentView),
  };
}

export function updateNodePlacement(
  doc: SchematicDocument,
  ownerKind: 'component' | 'instance' | 'port',
  id: string,
  placement: NodePlacement,
): SchematicDocument {
  return withUpdatedView(doc, (view) => {
    const bucketKey =
      ownerKind === 'component' ? 'components' : ownerKind === 'instance' ? 'instances' : 'ports';
    return {
      ...view,
      [bucketKey]: {
        ...view[bucketKey],
        [id]: { ...placement },
      },
    };
  });
}

export function updateWireWaypoints(
  doc: SchematicDocument,
  connectionId: string,
  waypoints: readonly Point[],
): SchematicDocument {
  return withUpdatedView(doc, (view) => {
    const existing = view.wires[connectionId];
    return {
      ...view,
      wires: {
        ...view.wires,
        [connectionId]: {
          waypoints: waypoints.map((pt) => ({ x: pt.x, y: pt.y })),
          ...(existing?.tap ? { tap: { x: existing.tap.x, y: existing.tap.y } } : {}),
        },
      },
    };
  });
}

export function updateWireLayout(
  doc: SchematicDocument,
  wireKey: string,
  layout: WireViewLayout | undefined,
): SchematicDocument {
  return withUpdatedView(doc, (view) => {
    const wires = { ...view.wires };
    if (!layout || (!layout.tap && layout.waypoints.length === 0)) {
      delete wires[wireKey];
    } else {
      wires[wireKey] = {
        waypoints: layout.waypoints.map((pt) => ({ x: pt.x, y: pt.y })),
        ...(layout.tap ? { tap: { x: layout.tap.x, y: layout.tap.y } } : {}),
      };
    }
    return { ...view, wires };
  });
}

export function updateComponentInDoc(
  doc: SchematicDocument,
  componentId: string,
  updater: (comp: ComponentDecl) => ComponentDecl,
): SchematicDocument {
  const components = (doc.components ?? []).map((c) => (c.id === componentId ? updater(c) : c));
  return {
    ...doc,
    components,
  };
}

export function updateInstanceInDoc(
  doc: SchematicDocument,
  instanceId: string,
  updater: (inst: InstanceDecl) => InstanceDecl,
): SchematicDocument {
  const instances = (doc.instances ?? []).map((inst) =>
    inst.instanceId === instanceId ? updater(inst) : inst,
  );
  return {
    ...doc,
    instances,
  };
}

export function updatePortInDoc(
  doc: SchematicDocument,
  portId: string,
  updater: (port: PortDecl) => PortDecl,
): SchematicDocument {
  const ports = (doc.ports ?? []).map((p) => (p.portId === portId ? updater(p) : p));
  return {
    ...doc,
    ports,
  };
}

export function updateProbeInDoc(
  doc: SchematicDocument,
  probeId: string,
  updater: (probe: ProbeDecl) => ProbeDecl,
): SchematicDocument {
  const probes = (doc.probes ?? []).map((pr) => (pr.probeId === probeId ? updater(pr) : pr));
  return {
    ...doc,
    probes,
  };
}
