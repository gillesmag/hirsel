// Cloudflare Worker: bind CATALOG to the Hirsel distribution R2 bucket and route
// hirsel.ai/releases/v2/* here. Read R2 directly: a withdrawn record must not
// survive in the edge cache. Clients still receive the object's cache policy.
export default {
  async fetch(request, { CATALOG }) {
    const url = new URL(request.url);
    const error = (status) => new Response(null, { status, headers: { "Cache-Control": "no-store" } });
    if (url.hostname !== "hirsel.ai" || !url.pathname.startsWith("/releases/v2/")) return error(404);
    if (request.method !== "GET" && request.method !== "HEAD") return error(405);
    let key;
    try {
      key = decodeURIComponent(url.pathname.slice(1));
    } catch {
      return error(400);
    }
    if (!/^releases\/v2\/(?:keys\.json|channels\.json|(?:records|tags|series|rolling|commits)\/[A-Za-z0-9.+-]+\.json)$/.test(key)) {
      return error(404);
    }
    const object = await CATALOG.get(key, { onlyIf: request.headers });
    if (!object) return error(404);
    const headers = new Headers();
    object.writeHttpMetadata(headers);
    headers.set("ETag", object.httpEtag);
    if (!("body" in object)) {
      const precondition = request.headers.has("If-Match") || request.headers.has("If-Unmodified-Since");
      return precondition ? error(412) : new Response(null, { status: 304, headers });
    }
    if (request.method === "HEAD") {
      await object.body.cancel();
      headers.set("Content-Length", String(object.size));
      return new Response(null, { headers });
    }
    return new Response(object.body, { headers });
  },
};
