/**
 * Talks to the QloudOS desktop, which shows this page in a frame. The messages
 * are described in the QloudOS developer documentation, under "Without the SDK".
 */

const CHANNEL = "qloudos-app-bridge";
const VERSION = 1;
const TIMEOUT_MS = 15_000;

class Desktop {
  #port;
  #waiting = new Map();
  #lastId = 0;

  constructor(port) {
    this.#port = port;
    port.onmessage = ({ data }) => {
      this.#waiting.get(data.id)?.(data);
      this.#waiting.delete(data.id);
    };
  }

  /** Tells the desktop that the page has drawn itself. */
  async ready() {
    await this.#request("ready", {});
  }

  /** Asks for a sign-in code that only the holder of the challenge's verifier can redeem. */
  async signInCode(codeChallenge) {
    return (await this.#request("auth.code", { codeChallenge })).code;
  }

  #request(method, params) {
    const id = ++this.#lastId;
    return withTimeout((resolve, reject) => {
      this.#waiting.set(id, (answer) => {
        if (answer.ok) resolve(answer.result);
        else reject(new Error(`QloudOS could not sign you in: ${answer.error.message}`));
      });
      this.#port.postMessage({ id, method, params });
      return () => this.#waiting.delete(id);
    });
  }
}

/**
 * Connects to the desktop. Only messages from `origin` are believed: any other
 * site that framed this page could sign the person in as somebody else.
 */
export async function connectToDesktop(origin) {
  if (window.parent === window) throw new Error("Open this app in QloudOS.");
  const desktop = await withTimeout((resolve) => {
    const onMessage = (event) => {
      if (event.source !== window.parent || event.origin !== origin) return;
      const { channel, type, version } = event.data ?? {};
      const port = event.ports[0];
      if (channel === CHANNEL && type === "welcome" && version === VERSION && port) {
        resolve(new Desktop(port));
      }
    };
    window.addEventListener("message", onMessage);
    window.parent.postMessage({ channel: CHANNEL, type: "hello", version: VERSION }, "*");
    return () => window.removeEventListener("message", onMessage);
  });
  await desktop.ready();
  return desktop;
}

/** Like `new Promise`, but gives up after a while. `start` returns its clean-up. */
function withTimeout(start) {
  let cleanUp;
  let timer;
  return new Promise((resolve, reject) => {
    timer = setTimeout(() => reject(new Error("QloudOS did not answer.")), TIMEOUT_MS);
    cleanUp = start(resolve, reject);
  }).finally(() => {
    clearTimeout(timer);
    cleanUp();
  });
}
