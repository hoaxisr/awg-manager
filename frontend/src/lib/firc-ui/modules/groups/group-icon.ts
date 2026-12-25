import exceptions from "./icon-exceptions.json" with { type: "json" };
import sources from "./icon-sources.json" with { type: "json" };
import { QURE_BASE } from "./qure-icons";

const RAW = "https://raw.githubusercontent.com/";
const ID = /^[A-Za-z0-9._+&!-]{1,64}$/;

export const ICON_REGISTRY_URL = RAW + "hoaxisr/firc/main/tools/icon-registry/v1.json";

function sourceOf(id: string) {
  const end = id.indexOf(".");
  if (end < 1) return;
  const source = id.slice(0, end);
  return Object.hasOwn(sources, source) ? (source as keyof typeof sources) : undefined;
}

export function iconUrl(id: string): string | undefined {
  if (!ID.test(id)) return;
  const source = sourceOf(id);
  if (!source) return QURE_BASE + encodeURIComponent(id) + ".png";

  const base = RAW + sources[source];
  if (Object.hasOwn(exceptions, id)) return base + exceptions[id as keyof typeof exceptions];

  const path = id.slice(source.length + 1).split("!");
  if (path.some((part) => !part || /^\.+$/.test(part))) return;

  const [folder] = path;
  let ext: string;
  switch (source) {
    case "orz3":
      if (path.length !== 2 || !/^(Alpha|Color)$/.test(folder)) return;
      ext = "png";
      break;
    case "blackmatrix7":
      if (path.length < 2 || !/^(color|dark|mini|qure|task|matrix)$/.test(folder)) return;
      ext = folder === "matrix" ? "jpg" : "png";
      break;
    case "dashboard":
      if (path.length < 2 || !/^(png|svg|webp)$/.test(folder)) return;
      ext = folder;
      break;
    default:
      if (path.length !== 1) return;
      ext = "svg";
  }
  return base + path.map(encodeURIComponent).join("/") + "." + ext;
}

export function iconLabel(id: string) {
  if (Object.hasOwn(exceptions, id)) {
    const path = exceptions[id as keyof typeof exceptions];
    return decodeURIComponent(path.slice(path.lastIndexOf("/") + 1, path.lastIndexOf(".")));
  }
  const source = sourceOf(id);
  return source ? id.slice(Math.max(id.lastIndexOf("!"), source.length) + 1) : id;
}

const normalize = (text: string) => text.toLowerCase().replace(/[\s_-]+/g, "");
const searchKeys = new WeakMap<readonly string[], string[]>();

export function findIcons(icons: readonly string[], query: string): readonly string[] {
  const term = normalize(query);
  if (!term) return icons;
  let keys = searchKeys.get(icons);
  if (!keys) {
    keys = icons.map((id) => normalize(iconLabel(id)) + "|" + normalize(id));
    searchKeys.set(icons, keys);
  }
  return icons.filter((_, i) => keys[i].includes(term));
}

export function parseIconRegistry(value: unknown): string[] {
  if (!Array.isArray(value) || !value.length || value.length > 16_000) {
    throw new Error("Invalid icon registry");
  }
  const ids = new Set<string>();
  for (const id of value) {
    if (
      typeof id !== "string" ||
      !(sourceOf(id) || /^[A-Za-z0-9_+&!-]+$/.test(id)) ||
      !iconUrl(id) ||
      ids.has(id)
    ) {
      throw new Error("Invalid icon registry entry");
    }
    ids.add(id);
  }
  return value;
}

export async function fetchIconRegistryText(url: string, maxBytes: number): Promise<string> {
  const response = await fetch(url, {
    credentials: "omit",
    redirect: "error",
    referrerPolicy: "no-referrer",
    signal: AbortSignal.timeout(8000),
  });
  if (!response.ok || !response.body || Number(response.headers.get("content-length")) > maxBytes) {
    void response.body?.cancel().catch(() => {});
    throw new Error("Unavailable icon registry");
  }
  const reader = response.body.getReader();
  const decoder = new TextDecoder("utf-8", { fatal: true });
  let size = 0;
  let text = "";
  try {
    for (;;) {
      const { value, done } = await reader.read();
      if (done) break;
      size += value.byteLength;
      if (size > maxBytes) throw new Error("Icon registry too large");
      text += decoder.decode(value, { stream: true });
    }
  } catch (error) {
    void reader.cancel().catch(() => {});
    throw error;
  }
  return text + decoder.decode();
}

function downloadIconRegistry(): Promise<string[]> {
  const maxBytes = 512 * 1024;
  return new Promise<string>((resolve, reject) => {
    const frame = document.createElement("iframe");
    frame.hidden = true;
    frame.sandbox.add("allow-scripts");
    frame.srcdoc = `<script>(${fetchIconRegistryText})(${JSON.stringify(ICON_REGISTRY_URL)},${maxBytes})
      .then(text => parent.postMessage(text, "*"), () => parent.postMessage(null, "*"))</script>`;

    function cleanup() {
      clearTimeout(timer);
      removeEventListener("message", receive);
      frame.remove();
    }

    function receive(event: MessageEvent) {
      if (event.source !== frame.contentWindow || event.origin !== "null") return;
      cleanup();
      if (typeof event.data === "string" && event.data.length <= maxBytes) {
        resolve(event.data);
      } else {
        reject(new Error("Unavailable icon registry"));
      }
    }

    const timer = setTimeout(() => {
      cleanup();
      reject(new Error("Icon registry timed out"));
    }, 8500);
    addEventListener("message", receive);
    document.body.append(frame);
  }).then((text) => parseIconRegistry(JSON.parse(text)));
}

let registry: Promise<string[]> | undefined;

export function loadIconRegistry() {
  return (registry ??= downloadIconRegistry().catch((error) => {
    registry = undefined;
    throw error;
  }));
}
