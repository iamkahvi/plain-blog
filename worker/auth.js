import {
  base64UrlDecode,
  pkceChallenge,
  randomToken,
  signToken,
  timingSafeEqual,
  verifyToken,
} from "./crypto.js";

const decoder = new TextDecoder();

export const OAUTH_COOKIE = "pb_oauth";
export const SESSION_COOKIE = "pb_session";

const OAUTH_TTL_SECONDS = 600;
const SESSION_TTL_SECONDS = 60 * 60 * 24 * 30;

export function parseCookies(header) {
  const cookies = Object.create(null);
  if (!header) return cookies;
  for (const part of header.split(";")) {
    const index = part.indexOf("=");
    if (index <= 0) continue;
    const name = part.slice(0, index).trim();
    const value = part.slice(index + 1).trim();
    if (name) cookies[name] = value;
  }
  return cookies;
}

export function serializeCookie(name, value, { path = "/", maxAge, httpOnly = true, sameSite = "Lax", secure = false } = {}) {
  const parts = [`${name}=${value}`, `Path=${path}`, `SameSite=${sameSite}`];
  if (typeof maxAge === "number") parts.push(`Max-Age=${maxAge}`);
  if (httpOnly) parts.push("HttpOnly");
  if (secure) parts.push("Secure");
  return parts.join("; ");
}

export function sanitizeReturnTo(value) {
  if (typeof value !== "string" || !value.startsWith("/") || value.startsWith("//")) {
    return "/";
  }
  if (/[\x00-\x1f\x7f\\]/.test(value)) {
    return "/";
  }
  try {
    const parsed = new URL(value, "https://return.invalid");
    if (parsed.origin !== "https://return.invalid") return "/";
    return `${parsed.pathname}${parsed.search}`;
  } catch {
    return "/";
  }
}

export function deriveHandle(email) {
  if (typeof email !== "string") return "reader";
  const at = email.indexOf("@");
  const raw = (at > 0 ? email.slice(0, at) : email).trim();
  const clean = raw.replace(/[\x00-\x1f\x7f]/g, "").slice(0, 64);
  return clean || "reader";
}

export function isAdminEmail(email, adminEmails) {
  if (typeof email !== "string" || typeof adminEmails !== "string") return false;
  const normalized = email.trim().toLowerCase();
  if (!normalized) return false;
  return adminEmails
    .split(",")
    .map((entry) => entry.trim().toLowerCase())
    .filter(Boolean)
    .includes(normalized);
}

export function isSameOriginRequest(request, expectedOrigin) {
  const origin = request.headers.get("Origin");
  if (origin) return origin === expectedOrigin;
  const secFetchSite = request.headers.get("Sec-Fetch-Site");
  return secFetchSite === "same-origin";
}

function decodeJwtPayload(jwt) {
  if (typeof jwt !== "string") return null;
  const parts = jwt.split(".");
  if (parts.length !== 3) return null;
  const bytes = base64UrlDecode(parts[1]);
  if (!bytes) return null;
  try {
    return JSON.parse(decoder.decode(bytes));
  } catch {
    return null;
  }
}

function redirectResponse(location, cookies = []) {
  const headers = new Headers({
    Location: location,
    "Cache-Control": "no-store",
  });
  for (const cookie of cookies) {
    headers.append("Set-Cookie", cookie);
  }
  return new Response(null, { status: 302, headers });
}

export async function handleLogin(request, env) {
  if (!env.GOOGLE_CLIENT_ID || !env.SESSION_SECRET) {
    return Response.json({ error: "Auth is not configured." }, { status: 500, headers: { "Cache-Control": "no-store" } });
  }
  const url = new URL(request.url);
  const returnTo = sanitizeReturnTo(url.searchParams.get("returnTo"));
  const state = randomToken(32);
  const codeVerifier = randomToken(32);
  const codeChallenge = await pkceChallenge(codeVerifier);
  const secure = url.protocol === "https:";

  const oauthToken = await signToken(
    { state, codeVerifier, returnTo, exp: Date.now() + OAUTH_TTL_SECONDS * 1000 },
    env.SESSION_SECRET,
  );

  const authUrl = new URL("https://accounts.google.com/o/oauth2/v2/auth");
  authUrl.searchParams.set("client_id", env.GOOGLE_CLIENT_ID);
  authUrl.searchParams.set("redirect_uri", `${url.origin}/api/auth/callback`);
  authUrl.searchParams.set("response_type", "code");
  authUrl.searchParams.set("scope", "openid email");
  authUrl.searchParams.set("state", state);
  authUrl.searchParams.set("code_challenge", codeChallenge);
  authUrl.searchParams.set("code_challenge_method", "S256");
  authUrl.searchParams.set("prompt", "select_account");

  const oauthCookie = serializeCookie(OAUTH_COOKIE, oauthToken, {
    path: "/api/auth",
    maxAge: OAUTH_TTL_SECONDS,
    secure,
  });
  return redirectResponse(authUrl.toString(), [oauthCookie]);
}

export async function handleCallback(request, env, fetcher = fetch) {
  if (!env.GOOGLE_CLIENT_ID || !env.GOOGLE_CLIENT_SECRET || !env.SESSION_SECRET || !env.DB) {
    return Response.json({ error: "Auth is not configured." }, { status: 500, headers: { "Cache-Control": "no-store" } });
  }
  const url = new URL(request.url);
  const secure = url.protocol === "https:";
  const clearOauth = serializeCookie(OAUTH_COOKIE, "", {
    path: "/api/auth",
    maxAge: 0,
    secure,
  });

  const cookies = parseCookies(request.headers.get("Cookie"));
  const oauthPayload = await verifyToken(cookies[OAUTH_COOKIE], env.SESSION_SECRET);
  if (!oauthPayload || typeof oauthPayload.state !== "string" || typeof oauthPayload.codeVerifier !== "string") {
    return Response.json(
      { error: "Invalid or expired sign-in state." },
      { status: 400, headers: { "Cache-Control": "no-store", "Set-Cookie": clearOauth } },
    );
  }

  const returnTo = sanitizeReturnTo(oauthPayload.returnTo);
  if (url.searchParams.get("error")) {
    return redirectResponse(`${returnTo}#post-interactions`, [clearOauth]);
  }

  const code = url.searchParams.get("code");
  const state = url.searchParams.get("state");
  if (!code || !state || !(await timingSafeEqual(state, oauthPayload.state))) {
    return Response.json(
      { error: "Sign-in state check failed." },
      { status: 400, headers: { "Cache-Control": "no-store", "Set-Cookie": clearOauth } },
    );
  }

  const tokenBody = new URLSearchParams({
    code,
    client_id: env.GOOGLE_CLIENT_ID,
    client_secret: env.GOOGLE_CLIENT_SECRET,
    redirect_uri: `${url.origin}/api/auth/callback`,
    grant_type: "authorization_code",
    code_verifier: oauthPayload.codeVerifier,
  });

  const tokenResponse = await fetcher("https://oauth2.googleapis.com/token", {
    method: "POST",
    headers: { "Content-Type": "application/x-www-form-urlencoded" },
    body: tokenBody.toString(),
  });
  if (!tokenResponse.ok) {
    return Response.json(
      { error: "Google token exchange failed." },
      { status: 502, headers: { "Cache-Control": "no-store", "Set-Cookie": clearOauth } },
    );
  }

  const tokenData = await tokenResponse.json();
  if (!tokenData || typeof tokenData.access_token !== "string") {
    return Response.json(
      { error: "Google token response is invalid." },
      { status: 502, headers: { "Cache-Control": "no-store", "Set-Cookie": clearOauth } },
    );
  }

  const userInfoResponse = await fetcher("https://openidconnect.googleapis.com/v1/userinfo", {
    headers: { Authorization: `Bearer ${tokenData.access_token}` },
  });
  if (!userInfoResponse.ok) {
    return Response.json(
      { error: "Could not read Google account info." },
      { status: 502, headers: { "Cache-Control": "no-store", "Set-Cookie": clearOauth } },
    );
  }

  const info = await userInfoResponse.json();
  if (!info || typeof info.sub !== "string" || !info.sub || typeof info.email !== "string" || !info.email.includes("@") || info.email_verified !== true) {
    return Response.json(
      { error: "Verified Google email is required." },
      { status: 403, headers: { "Cache-Control": "no-store", "Set-Cookie": clearOauth } },
    );
  }

  if (typeof tokenData.id_token === "string") {
    const claims = decodeJwtPayload(tokenData.id_token);
    const validIssuer = claims?.iss === "https://accounts.google.com" || claims?.iss === "accounts.google.com";
    if (!claims || !validIssuer || claims.aud !== env.GOOGLE_CLIENT_ID || claims.sub !== info.sub) {
      return Response.json(
        { error: "Google ID token check failed." },
        { status: 403, headers: { "Cache-Control": "no-store", "Set-Cookie": clearOauth } },
      );
    }
  }

  const email = info.email.trim().toLowerCase();
  const handle = deriveHandle(email);

  await env.DB.prepare(
    `INSERT INTO users (id, email, handle)
     VALUES (?1, ?2, ?3)
     ON CONFLICT(id) DO UPDATE SET
       email = excluded.email,
       handle = excluded.handle,
       updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now')`,
  )
    .bind(info.sub, email, handle)
    .run();

  const sessionToken = await signToken(
    { sub: info.sub, exp: Date.now() + SESSION_TTL_SECONDS * 1000 },
    env.SESSION_SECRET,
  );
  const sessionCookie = serializeCookie(SESSION_COOKIE, sessionToken, {
    path: "/",
    maxAge: SESSION_TTL_SECONDS,
    secure,
  });

  return redirectResponse(`${returnTo}#post-interactions`, [clearOauth, sessionCookie]);
}

export function handleLogout(request) {
  const url = new URL(request.url);
  if (!isSameOriginRequest(request, url.origin)) {
    return Response.json({ error: "Cross-origin request rejected." }, { status: 403, headers: { "Cache-Control": "no-store" } });
  }
  const clearSession = serializeCookie(SESSION_COOKIE, "", {
    path: "/",
    maxAge: 0,
    secure: url.protocol === "https:",
  });
  return Response.json(
    { ok: true },
    { status: 200, headers: { "Cache-Control": "no-store", "Set-Cookie": clearSession } },
  );
}

export async function getSessionUser(request, env) {
  if (!env.SESSION_SECRET || !env.DB) return null;
  const cookies = parseCookies(request.headers.get("Cookie"));
  const payload = await verifyToken(cookies[SESSION_COOKIE], env.SESSION_SECRET);
  if (!payload || typeof payload.sub !== "string" || !payload.sub) return null;

  const row = await env.DB.prepare("SELECT id, email, handle FROM users WHERE id = ?1")
    .bind(payload.sub)
    .first();
  if (!row) return null;

  return {
    id: row.id,
    email: row.email,
    handle: row.handle,
    isAdmin: isAdminEmail(row.email, env.ADMIN_EMAIL),
  };
}
