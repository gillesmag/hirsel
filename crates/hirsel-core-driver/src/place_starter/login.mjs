import {createPrivateKey, sign} from 'node:crypto';
import {readFileSync} from 'node:fs';

const key = createPrivateKey({
  key: JSON.parse(readFileSync(new URL('.dev-issuer.jwk', import.meta.url), 'utf8')),
  format: 'jwk',
});
const lifetime = Number(process.argv[2] ?? 600);
if (!Number.isInteger(lifetime) || lifetime <= 0 || lifetime > 3600) {
  throw new Error('login.mjs expects a positive lifetime in seconds, at most 3600');
}
const encode = value => Buffer.from(JSON.stringify(value)).toString('base64url');
const header = encode({alg: 'EdDSA', kid: 'local'});
const claims = encode({
  iss: 'https://place.local.invalid',
  aud: 'place-starter',
  sub: 'local',
  exp: Math.floor(Date.now() / 1000) + lifetime,
});
const payload = `${header}.${claims}`;
console.log(`${payload}.${sign(null, Buffer.from(payload), key).toString('base64url')}`);
