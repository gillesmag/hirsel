# Static HTTP assets

Prepare the public asset directory at build time with `core/tools/http_assets.py`:

```sh
python3 core/tools/http_assets.py web/ dist/ --gzip
```

The tool resolves each HTML entry's transitive static ES module graph, rewrites
static module references and the entry's import map to fingerprinted aliases,
injects dependency-ordered `<link rel="modulepreload">` tags into the head, and
writes the prepared files to `dist/` at their original paths without alias-named
copies. Pass `--mount /vm/assets/r1` when serving below a non-root prefix, and
`--gzip` to write deterministic `.gz` sidecars for compressible media types
(text, HTML, CSS, JavaScript, JSON, source maps, SVG and WebAssembly).

Call `assets.from_dir(dist, take mount)` at startup with a `Dir` rooted at the
prepared directory and a `List[String]` of decoded URL path segments. For
`/vm/assets/r1/`, pass the three segments `vm`, `assets` and `r1`. A file named
`x` directly in `dist` then serves at `/vm/assets/r1/x`. Pass `list.new()` to
mount at `/`. Store the returned `assets.Manifest` in the router state. A GET
handler can then return `Ok(Reply(assets.respond(req, files)?))` using only that
manifest.

`respond` matches whole decoded segments and looks up the suffix relative to
`dist`. A request at the mount root serves `index.html` (or `200.html` if absent),
and an unmatched extensionless non-dotfile route under the mount falls back to
`200.html` (or `index.html` if absent) with `no-cache`. A request outside the
mount or for an unknown asset with an extension gets an empty 404; callers can
inspect the status with `http.response_status`.
HTTP rejects raw and percent-encoded dot segments before the handler runs.

The builder walks subdirectories and assigns a media type by file extension,
ignoring ASCII case. Unknown extensions use `application/octet-stream`.
A read failure, symbolic link, or collision between an original and fingerprinted
URL fails the build. A `.gz` sibling beside a compressible file serves as its
gzip representation. Compressing once at build time keeps compression off the
request path and permits byte ranges over the encoded representation.

The builder hashes each file in 8 KiB chunks and stores only paths, lengths,
modification times and validators. For each request, `respond` compares the
selected file's size and modification time with the hashed version. If either
changed, it hashes the file again and serves the new version under its original
name, while the fingerprinted name of the old version gets 404. The connection
opens the file under the manifest's read-only grant and sends its byte span
through its existing output buffer (8 KiB by default). If the file changes between
`respond` and the send, the response is a 500 before any header is sent. Every
response's length and ETag therefore describe the bytes it carries. A file
rewritten in place while its body is being sent ends the connection early.
For a release, keep the directory unchanged and build a manifest for a fresh
directory to deploy new files.

The original path uses `no-cache`. The alias includes the first eight hex digits
of the identity SHA-256 and uses `public, max-age=31536000, immutable`.
`Accept-Encoding` selects a representation. Each carries its own strong ETag
and `Vary: Accept-Encoding`. A matching `If-None-Match` gives 304.

GET accepts a single inclusive, open-ended, or suffix byte range. A 206
includes the media type and `Content-Range` for the selected representation.
An unsatisfiable range gives 416 with `Content-Range: bytes */length`.
A positive suffix on an empty file gives an empty 200.
Multiple ranges or a mismatched `If-Range` give the full 200 response.
HEAD reports the full representation length and omits the body.

[HTTP](http.md) · [HTTP-14](../../../docs/spec/http.md#http-14-static-asset-manifest)
