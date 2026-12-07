// Fixed parameters bound by the versioned format. Authenticity is verified before restore.
const magic = new TextEncoder().encode("VESTRUM1");
async function key(pass: string, salt: Uint8Array<ArrayBuffer>) {
  const material = await crypto.subtle.importKey(
    "raw",
    new TextEncoder().encode(pass),
    "PBKDF2",
    false,
    ["deriveKey"],
  );
  return crypto.subtle.deriveKey(
    { name: "PBKDF2", hash: "SHA-256", salt, iterations: 600000 },
    material,
    { name: "AES-GCM", length: 256 },
    false,
    ["encrypt", "decrypt"],
  );
}
export async function seal(plain: string, pass: string) {
  const salt = crypto.getRandomValues(new Uint8Array(16)),
    iv = crypto.getRandomValues(new Uint8Array(12));
  const cipher = await crypto.subtle.encrypt(
    { name: "AES-GCM", iv, additionalData: magic },
    await key(pass, salt),
    new TextEncoder().encode(plain),
  );
  return new Blob([magic, salt, iv, cipher], {
    type: "application/octet-stream",
  });
}
export async function unseal(file: File, pass: string) {
  if (file.size > 19 * 1024 * 1024) throw Error("Archive too large.");
  const bytes = new Uint8Array(await file.arrayBuffer());
  if (bytes.length < 52 || !magic.every((v, i) => bytes[i] === v))
    throw Error("Unsupported vault file.");
  try {
    const decrypted = await crypto.subtle.decrypt(
      { name: "AES-GCM", iv: bytes.slice(24, 36), additionalData: magic },
      await key(pass, bytes.slice(8, 24)),
      bytes.slice(36),
    );
    return new TextDecoder("utf-8", { fatal: true }).decode(decrypted);
  } catch {
    throw Error(
      "Could not unlock this file. Check its passphrase and integrity.",
    );
  }
}
// Native hosts (the Android debug shell) expose `window.vestrumAndroid` with
// a saveBytes hook because a WebView cannot follow a blob: download. Browsers
// keep the object-URL path unchanged.
type NativeHost = {
  vestrumAndroid?: {
    saveBytes?: (base64: string, name: string, mime: string) => void;
  };
};
export function download(blob: Blob, name: string) {
  const host = (window as unknown as NativeHost).vestrumAndroid;
  if (host?.saveBytes) {
    void blob.arrayBuffer().then((buf) => {
      const bytes = new Uint8Array(buf);
      let bin = "";
      for (let i = 0; i < bytes.length; i += 0x8000)
        bin += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
      host.saveBytes!(btoa(bin), name, blob.type || "application/octet-stream");
    });
    return;
  }
  const url = URL.createObjectURL(blob);
  const a = document.createElement("a");
  a.href = url;
  a.download = name;
  a.click();
  setTimeout(() => URL.revokeObjectURL(url), 2000);
}
