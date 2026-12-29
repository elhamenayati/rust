/** Calls the server's API, signing the person in where the server asks for it. */

import { connectToDesktop } from "./desktop.js";

class ApiError extends Error {
  constructor(status, message) {
    super(message);
    this.status = status;
  }
}

async function request(method, path, body, token) {
  const headers = {};
  if (body !== undefined) headers["Content-Type"] = "application/json";
  if (token) headers["Authorization"] = `Bearer ${token}`;

  let response;
  try {
    response = await fetch(path, { method, headers, body: JSON.stringify(body) });
  } catch {
    throw new Error("Can't reach the server. Check that it is running.");
  }
  if (!response.ok) {
    // Not every error is JSON, for example an error page from a proxy.
    const { error } = await response.json().catch(() => ({}));
    throw new ApiError(response.status, error ?? `The server returned an error (${response.status}).`);
  }
  return response.status === 204 ? undefined : response.json();
}

/** Sends a request as the signed-in person, signing them in again if their session has ended. */
async function send(method, path, body) {
  const session = currentSession();
  try {
    return await request(method, path, body, await session);
  } catch (error) {
    if (error.status !== 401) throw error;
    forgetSession(session);
    return request(method, path, body, await currentSession());
  }
}

/**
 * Resolves to the session token, or null where the server has no login. It
 * lives in memory because pages inside the QloudOS desktop have no cookies or
 * storage. Sharing the promise means that requests made together sign the
 * person in once.
 */
let sharedSession = null;
let desktop = null;

function currentSession() {
  if (!sharedSession) {
    const session = signIn();
    sharedSession = session;
    // A failed sign-in is tried again by the next request.
    session.catch(() => forgetSession(session));
  }
  return sharedSession;
}

function forgetSession(session) {
  if (sharedSession === session) sharedSession = null;
}

async function signIn() {
  if (!desktop) {
    const { desktopOrigin } = await request("GET", "/api/config");
    if (!desktopOrigin) return null;
    desktop = await connectToDesktop(desktopOrigin);
  }
  const { id, challenge } = await request("POST", "/session/begin");
  const code = await desktop.signInCode(challenge);
  const { token } = await request("POST", "/session/complete", { id, code });
  return token;
}

export const listTodos = () => send("GET", "/api/todos");
export const createTodo = (title) => send("POST", "/api/todos", { title });
export const updateTodo = (id, changes) => send("PATCH", `/api/todos/${id}`, changes);

export async function deleteTodo(id) {
  try {
    await send("DELETE", `/api/todos/${id}`);
  } catch (error) {
    // Already gone, for example deleted in another tab: the goal is met.
    if (error.status !== 404) throw error;
  }
}
