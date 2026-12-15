#!/usr/bin/env node
// The TEST identity provider of the fronts' end-to-end tests: an OIDC issuer on this machine
// that signs an ID token for whoever asks. It exists so that sign-in with a provider is tested
// end to end without any real provider: front/scripts/with-stack.sh starts it and starts the
// service as a test build (cargo feature `test-idp`) that trusts its key. A release build of the
// service has no such provider, and nothing here is reachable from another machine.
//
//   node test-idp.mjs <port> <client id>
//
//   GET  /jwks    the public key, as the real providers publish theirs
//   POST /token   {"sub", "nonce", "email"?, "given_name"?} -> {"id_token"}   (RS256, 5 minutes)
//
// The key is made at start and lives in this process only.
import crypto from "node:crypto";
import http from "node:http";

const [port, clientId] = [Number(process.argv[2]), process.argv[3]];
if (!port || !clientId) {
  console.error("usage: test-idp.mjs <port> <client id>");
  process.exit(2);
}
const issuer = `http://127.0.0.1:${port}`;
const kid = `test-${crypto.randomBytes(4).toString("hex")}`;
const { publicKey, privateKey } = crypto.generateKeyPairSync("rsa", { modulusLength: 2048 });
const jwks = { keys: [{ ...publicKey.export({ format: "jwk" }), kid, use: "sig", alg: "RS256" }] };

const part = (value) => Buffer.from(JSON.stringify(value)).toString("base64url");

function idToken({ sub, nonce, email, given_name }) {
  const now = Math.floor(Date.now() / 1000);
  const claims = { iss: issuer, aud: clientId, sub, nonce, email, given_name, iat: now, exp: now + 300 };
  const signed = `${part({ alg: "RS256", typ: "JWT", kid })}.${part(claims)}`;
  return `${signed}.${crypto.sign("RSA-SHA256", Buffer.from(signed), privateKey).toString("base64url")}`;
}

const server = http.createServer((request, response) => {
  // The web app of the test run is on another port of this machine.
  const headers = {
    "content-type": "application/json",
    "access-control-allow-origin": "*",
    "access-control-allow-headers": "content-type",
    "cache-control": "max-age=300",
  };
  const answer = (status, body) => response.writeHead(status, headers).end(JSON.stringify(body));
  if (request.method === "OPTIONS") return answer(204, {});
  if (request.method === "GET" && request.url === "/jwks") return answer(200, jwks);
  if (request.method === "POST" && request.url === "/token") {
    let text = "";
    request.on("data", (chunk) => (text += chunk));
    request.on("end", () => {
      try {
        const asked = JSON.parse(text);
        if (typeof asked.sub !== "string" || typeof asked.nonce !== "string") throw new Error("sub, nonce");
        answer(200, { id_token: idToken(asked) });
      } catch {
        answer(400, { error: "send {sub, nonce} as JSON" });
      }
    });
    return;
  }
  answer(404, { error: "not found" });
});
server.listen(port, "127.0.0.1", () => console.error(`test-idp: ${issuer} (client ${clientId})`));
for (const signal of ["SIGINT", "SIGTERM"]) process.on(signal, () => server.close(() => process.exit(0)));
