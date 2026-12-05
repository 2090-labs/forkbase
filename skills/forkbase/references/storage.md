<!-- Generated from docs/storage.md by docs/build-llms.sh: edit that file, not this one. -->

# Storage

`/storage/v1` keeps files in buckets, the way Supabase Storage does:

```ts
await supabase.storage.from("avatars").upload(`${user.id}/me.png`, file, { upsert: true });
const { data } = supabase.storage.from("avatars").getPublicUrl(`${user.id}/me.png`);
```

Each file is a row in `storage.objects`. Its bytes live in a backend:

```toml
[storage]
backend = "local"            # a folder: storage.path, default <data>/storage
file_size_limit = 52428800   # bytes; a bucket may set less

# or S3, and anything that speaks it (MinIO, Cloudflare R2, ...)
backend = "s3"
s3_bucket = "myapp-files"
s3_region = "eu-west-1"                     # default: AWS_REGION, then us-east-1
s3_endpoint = "https://<account>.r2.cloudflarestorage.com"   # S3-compatible services only
# keys: FORKBASE_S3_ACCESS_KEY_ID / FORKBASE_S3_SECRET_ACCESS_KEY, else AWS_* or the machine's role
```

## Who may do what

Row-level security on `storage.objects` (and `storage.buckets`) decides. Every request reads and writes those rows
as the caller. With no policy, only the service key reaches them.

Policies can use `auth.uid()`, the row's `owner` (who uploaded it), and the helpers `storage.foldername(name)`,
`storage.filename(name)` and `storage.extension(name)`:

```sql
-- each person reads and writes only their own folder in "docs"
create policy own_folder on storage.objects for all to authenticated
  using (bucket_id = 'docs' and (storage.foldername(name))[1] = auth.uid())
  with check (bucket_id = 'docs' and (storage.foldername(name))[1] = auth.uid());
```

## Buckets

| Route | |
|---|---|
| `GET /bucket`, `POST /bucket` | list; make one: `{id, name?, public?, file_size_limit?, allowed_mime_types?}` |
| `GET`, `PUT`, `DELETE /bucket/{id}` | read, change, delete (an empty bucket) |
| `POST /bucket/{id}/empty` | delete every file in it |

- `public: true`: anyone reads its files at `/object/public/{bucket}/{path}`, no key.
- `file_size_limit`: bytes, or `"5MB"`.
- `allowed_mime_types`: `["image/*", "application/pdf"]`.

## Files

| Route | |
|---|---|
| `POST /object/{bucket}/{path}` | upload: a raw body with its `content-type`, or a form as supabase-js sends a Blob. `x-upsert: true` replaces a file already there |
| `PUT /object/{bucket}/{path}` | replace only |
| `GET /object/{bucket}/{path}` | download (`?download` to save it); byte ranges, `etag`, conditions (below) |
| `GET /object/public/{bucket}/{path}` | download from a public bucket, no key |
| `GET /object/info/{bucket}/{path}` | its size, type, owner, times |
| `POST /object/list/{bucket}` | `{prefix, search, limit, offset, sortBy}`; folders come back with `id: null`, ordered and paged with the files, however many a prefix holds |
| `POST /object/move`, `POST /object/copy` | `{bucketId, sourceKey, destinationKey, destinationBucket?}` |
| `DELETE /object/{bucket}/{path}` | delete one |
| `DELETE /object/{bucket}` | `{"prefixes": ["a.png", "b/c.png"]}`: delete several |

## Signed URLs

- `POST /object/sign/{bucket}/{path}` `{"expiresIn": 60}` (or `POST /object/sign/{bucket}` with `paths`), by someone
  who may read the file: a URL anyone can read it at until then.
- `POST /object/upload/sign/{bucket}/{path}`, by someone who may upload there: a URL anyone can `PUT` that one file to
  for two hours. The file belongs to whoever made the URL.

## Byte ranges and conditions

Every download (as the caller, from a public bucket, by signed URL) answers `Range: bytes=a-b`, `bytes=a-` and
`bytes=-n` with `206` and `Content-Range`; a range wholly past the end is `416` (`Content-Range: bytes */size`).
Several ranges in one header get the whole file. Downloads say `Accept-Ranges: bytes`, `ETag` and `Last-Modified`,
and answer `304` to `If-None-Match` (the ETag) or `If-Modified-Since`; `If-Range` keeps a range only while the file
is unchanged. Video and audio players seek with this.

## Resumable uploads (TUS)

Large files go up in pieces with the TUS 1.0 protocol at `/upload/resumable`, as with Supabase:

```ts
import * as tus from "tus-js-client";

new tus.Upload(file, {
  endpoint: `${FORKBASE_URL}/storage/v1/upload/resumable`,
  headers: { authorization: `Bearer ${session.access_token}`, apikey: ANON_KEY, "x-upsert": "true" },
  uploadDataDuringCreation: true,
  removeFingerprintOnSuccess: true,
  metadata: { bucketName: "videos", objectName: "trip/day1.mp4", contentType: "video/mp4", cacheControl: "3600" },
  chunkSize: 6 * 1024 * 1024,
  onSuccess: () => console.log("done"),
}).start();
```

- Metadata: `bucketName` and `objectName` (required), `contentType`, `cacheControl`, `metadata` (JSON).
  `x-upsert: true` replaces a file already there; without it that is a `409`.
- Extensions: creation, creation-with-upload, creation-defer-length (`Upload-Defer-Length: 1`, the length sent
  with a later `PATCH`), termination (`DELETE`), expiration (`Upload-Expires`). `X-HTTP-Method-Override` works
  for clients that can't send `PATCH`.
- The bucket's size and type limits and the caller's policies are checked when the upload starts (the insert is
  tried and rolled back) and again when the last byte arrives, when the file is written as the caller. Every later
  request must come from the same caller.
- With a signed upload URL's token instead of a key: `POST /upload/resumable/sign` with `x-signature: <token>`.
- Each `PATCH` is kept in the backend (folder or S3) as a part, so an upload survives a restart. Uploads not
  finished within `storage.upload_expiry_s` (a day) are removed with their parts.

## Image transformations

```ts
supabase.storage.from("avatars").getPublicUrl("me.png", { transform: { width: 200, height: 200 } });
supabase.storage.from("photos").createSignedUrl("a.jpg", 60, { transform: { width: 800, quality: 70 } });
supabase.storage.from("photos").download("a.jpg", { transform: { width: 400, resize: "contain" } });
```

`/render/image/public|authenticated|sign/{bucket}/{path}` take `width`, `height` (1 to 2500), `resize` (`cover`,
the default, crops to fill; `contain` fits inside; `fill` stretches), `quality` (20 to 100, default 80) and `format`:
`origin` keeps the stored format, `webp`, `png` or `jpeg` choose one; with none, a PNG, GIF or WebP goes out as WebP
to browsers that accept it, and a JPEG stays JPEG. One side given keeps the proportions. Who may read the transformed
image is who may read the file; a signed URL carries its transformation in its token.

- Reads JPEG, PNG, WebP and GIF (its first frame). WebP is written lossless. AVIF is not made or read: the only pure
  Rust AVIF encoder is too heavy to build into the server.
- Each variant is made once and kept beside its file in the backend, removed with the file's bytes.
- Limits: `storage.image_max_input_bytes` (25 MiB) of stored image, 16384 pixels a side, `storage.image_max_dimension`
  (2500) out. A file that isn't an image is `415`. A few transformations run at once (half the CPU cores); the rest wait.
- `storage.image_transformation = false` turns it off (`404`).

## S3-compatible endpoint

`/storage/v1/s3` speaks S3, so the AWS CLI and SDKs, rclone and other S3 tools work with your buckets. Requests are
path-style and signed with AWS Signature Version 4, in the header or as a presigned URL.

With an **access key** (made in the dashboard's Storage page, or with the service key at `/storage/v1/s3-credentials`),
requests act with the service role, so policies don't apply, as Supabase's keys:

```sh
curl -X POST "$FORKBASE_URL/storage/v1/s3-credentials" -H "apikey: $SERVICE_KEY" \
  -H 'content-type: application/json' -d '{"description": "backups"}'
# {"id": "s3k_...", "access_key": "...", "secret_key": "...", ...}: the secret is shown this once

aws configure set aws_access_key_id <access_key>; aws configure set aws_secret_access_key <secret_key>
aws s3 ls --endpoint-url "$FORKBASE_URL/storage/v1/s3" s3://avatars/
```

`GET /s3-credentials` lists keys (never their secrets); `DELETE /s3-credentials/{id}` revokes one. The secrets are kept
sealed with a key made from the instance's secret.

With a **session token**, a request acts as a signed-in person and their policies decide, as anywhere else:

```ts
new S3Client({
  forcePathStyle: true,
  region: "us-east-1",                       // any region
  endpoint: `${FORKBASE_URL}/storage/v1/s3`,
  credentials: { accessKeyId: "forkbase", secretAccessKey: ANON_KEY, sessionToken: session.access_token },
});
```

Operations: ListBuckets, CreateBucket, DeleteBucket, HeadBucket, GetBucketLocation, ListObjects and ListObjectsV2
(prefix, delimiter, pages), GetObject (with `Range`, `If-Match`, `If-None-Match`, `response-*` overrides),
HeadObject, PutObject (`x-amz-meta-*` kept as the file's metadata; `If-None-Match: *`), CopyObject, DeleteObject,
DeleteObjects, and multipart uploads: CreateMultipartUpload, UploadPart, CompleteMultipartUpload,
AbortMultipartUpload, ListParts, ListMultipartUploads. Errors are S3's XML (`NoSuchKey`, `AccessDenied`, ...).

- Bodies may be plain (their `x-amz-content-sha256` checked), `UNSIGNED-PAYLOAD`, or `aws-chunked` (signed chunks
  checked one by one, or unsigned with trailing checksums, as current AWS SDKs send). CRC32, CRC32C and SHA-256
  checksums are checked; SHA-1 and CRC64NVME are accepted as sent; `Content-MD5` is not checked.
- ETags are the same as the storage API's (from the file's SHA-256), not MD5s.
- Not served: virtual-hosted buckets, versioning, ACLs, bucket policies, tagging, UploadPartCopy.
  `storage.s3_protocol = false` turns the endpoint off.

## Guarantees and limits

- Every upload is a new version of the bytes, so a reader never gets half of one. Replaced or deleted bytes are
  removed once no row points at them.
- `storage.file_size_limit` caps every file however it comes (a form, TUS, S3, multipart); a bucket may set less.
