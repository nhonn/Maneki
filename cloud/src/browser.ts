// The web app (apps/web) in a browser: which origins it may call from, and its relay socket. A browser can't set
// headers on a WebSocket, so the signature and app version native apps send as headers come as subprotocols:
//   codync.v1, maneki-sig.<b64url of the Maneki-Sig header>, maneki-app.<b64url of the Maneki-App header>
// The signature is the same one (method, host, path, time, nonce), so it opens this one socket once and holds no
// lasting secret. Only `codync.v1` goes on to the computer's Durable Object, which answers with it.

import { fromB64url } from "./auth";
import type { Env } from "./index";
import { ApiError } from "./routes/common";

export const SOCKET_PROTOCOL = "codync.v1";
const PROTOCOL_HEADERS = { "maneki-sig.": "Maneki-Sig", "maneki-app.": "Maneki-App" };
const PREFLIGHT = {
  "Access-Control-Allow-Methods": "GET, POST, PATCH, DELETE",
  "Access-Control-Allow-Headers": "Authorization, Maneki-Sig, Maneki-App, Content-Type",
  "Access-Control-Max-Age": "7200",
};

/** The request's origin when it is one of the web app's (`WEB_ORIGINS`), matched exactly. */
function webOrigin(req: Request, env: Env): string | null {
  const origin = req.headers.get("Origin");
  const allowed = (env.WEB_ORIGINS ?? "").split(",").map((s) => s.trim());
  return origin && allowed.includes(origin) ? origin : null;
}

/** `req` as the routes read it: a browser socket's signature and app version moved into their headers. */
export function readBrowser(req: Request, env: Env): Request {
  const offered = (req.headers.get("Sec-WebSocket-Protocol") ?? "").split(",").map((s) => s.trim());
  if (!offered.includes(SOCKET_PROTOCOL)) return req;
  if (!webOrigin(req, env)) throw new ApiError("forbidden", "This origin may not open relay sockets");
  const headers = new Headers(req.headers);
  headers.set("Sec-WebSocket-Protocol", SOCKET_PROTOCOL);
  for (const [prefix, name] of Object.entries(PROTOCOL_HEADERS)) {
    const value = fromB64url(offered.find((p) => p.startsWith(prefix))?.slice(prefix.length));
    if (value) headers.set(name, new TextDecoder().decode(value));
  }
  return new Request(req, { headers });
}

/** The answer to the web app's preflight (`withCors` names the origin); `null` for any other request. */
export function preflight(req: Request, env: Env, path: string): Response | null {
  if (req.method !== "OPTIONS" || !path.startsWith("/v1/") || !webOrigin(req, env)) return null;
  return new Response(null, { status: 204, headers: PREFLIGHT });
}

/** Lets the web app read `res`; a socket's upgrade and every other caller's answer stay as they are. */
export function withCors(req: Request, env: Env, res: Response): Response {
  const origin = webOrigin(req, env);
  if (!origin || res.status === 101) return res;
  const out = new Response(res.body, res);
  out.headers.set("Access-Control-Allow-Origin", origin);
  out.headers.append("Vary", "Origin");
  return out;
}
