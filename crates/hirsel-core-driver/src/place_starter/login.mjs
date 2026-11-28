import {createPrivateKey, sign} from 'node:crypto';
import {readFileSync} from 'node:fs';

const key = createPrivateKey({
  key: JSON.parse(readFileSync(new URL('.dev-issuer.jwk', import.meta.url), 'utf8')),
  format: 'jwk',
});
const encode = value => Buffer.from(JSON.stringify(value)).toString('base64url');
const header = encode({alg: 'EdDSA', kid: 'local'});
const claims = encode({
  iss: 'https://place.local.invalid',
  aud: 'place-starter',
  sub: 'local',
  exp: Math.floor(Date.now() / 1000) + 600,
});
const payload = `${header}.${claims}`;
console.log(`${payload}.${sign(null, Buffer.from(payload), key).toString('base64url')}`);
