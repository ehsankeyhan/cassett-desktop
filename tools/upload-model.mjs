// Usage, from the cassett-iran folder: node ../cassett-desktop/tools/upload-model.mjs <file> <key>
// Puts the stem model on Cassett's storage. Reads the storage settings from cassett-iran/.env and never prints them.
import { readFileSync, statSync, createReadStream } from 'node:fs';
import { createRequire } from 'node:module';
const web = '/Users/macbookpro/Documents/GitHub/cassett-iran';
const require = createRequire(`${web}/package.json`);
const { S3Client, PutObjectCommand, HeadObjectCommand } = require('@aws-sdk/client-s3');
const env = Object.fromEntries(readFileSync(`${web}/.env`, 'utf8').split('\n')
  .map(line => line.match(/^([A-Z0-9_]+)=(.*)$/)).filter(Boolean).map(([, k, v]) => [k, v.replace(/^['"]|['"]$/g, '')]));
const [file, key] = process.argv.slice(2);
const client = new S3Client({
  endpoint: env.S3_ENDPOINT || 'https://s3.ir-central1.arvanstorage.ir', region: env.S3_REGION || 'ir-thr-at1',
  credentials: { accessKeyId: env.S3_ACCESS_KEY_ID, secretAccessKey: env.S3_SECRET_ACCESS_KEY },
});
const Bucket = env.S3_BUCKET_NAME || 'casset';
try {
  await client.send(new HeadObjectCommand({ Bucket, Key: key }));
  console.log('already there, not replaced:', key);
  process.exit(0);
} catch (error) {
  if (error?.$metadata?.httpStatusCode !== 404 && error?.name !== 'NotFound') { console.log('check failed:', error?.name); process.exit(1); }
}
const began = Date.now();
await client.send(new PutObjectCommand({
  Bucket, Key: key, Body: createReadStream(file), ContentLength: statSync(file).size,
  ContentType: 'application/octet-stream', ACL: 'public-read', CacheControl: 'public, max-age=31536000, immutable',
}));
console.log('uploaded', key, Math.round((Date.now() - began) / 1000) + 's');
