#!/usr/bin/env python3
"""Publish release archives to storage.to using its authenticated upload API.

The API token is read only from STORAGE_TO_TOKEN. Free-account uploads may
expire; their expiry is kept in the public URL index. Credentials and owner
tokens are never written to disk or printed.
"""

from __future__ import annotations

import argparse
import json
import os
import sys
import urllib.error
import urllib.request
from pathlib import Path
from typing import Any
from urllib.parse import urlsplit

API_ROOT = "https://storage.to/api"
MAX_JSON = 1024 * 1024
MAX_PARTS = 10_000
RELEASE_SUFFIXES = (".zip", ".tar.gz", ".dmg", ".deb", ".appimage", ".exe")


class UploadError(RuntimeError):
    """A safe-to-display failure; never includes a request URL or credential."""


class _NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, req: Any, fp: Any, code: int, msg: str, headers: Any, newurl: str) -> None:
        return None


_HTTPS_OPENER = urllib.request.build_opener(_NoRedirect)


def _read_json(response: Any) -> dict[str, Any]:
    raw = response.read(MAX_JSON + 1)
    if len(raw) > MAX_JSON:
        raise UploadError("storage.to response exceeded the JSON size limit")
    try:
        value = json.loads(raw)
    except (UnicodeDecodeError, json.JSONDecodeError) as exc:
        raise UploadError("storage.to returned invalid JSON") from exc
    if not isinstance(value, dict) or value.get("success") is False:
        raise UploadError("storage.to rejected the request")
    return value


def api_request(method: str, endpoint: str, token: str, payload: dict[str, Any] | None = None, owner_token: str | None = None) -> dict[str, Any]:
    if not endpoint.startswith("/") or ".." in endpoint:
        raise UploadError("invalid storage.to API endpoint")
    headers = {"Accept": "application/json", "Authorization": f"Bearer {token}"}
    if payload is not None:
        headers["Content-Type"] = "application/json"
    if owner_token:
        headers["X-Owner-Token"] = owner_token
    data = None if payload is None else json.dumps(payload, separators=(",", ":")).encode("utf-8")
    request = urllib.request.Request(API_ROOT + endpoint, data=data, headers=headers, method=method)
    try:
        with _HTTPS_OPENER.open(request, timeout=90) as response:
            return _read_json(response)
    except urllib.error.HTTPError as exc:
        raise UploadError(f"storage.to API request failed (HTTP {exc.code})") from None
    except (urllib.error.URLError, TimeoutError, OSError):
        raise UploadError("storage.to API request could not be completed") from None


def _put(url: str, data: bytes, headers: dict[str, Any] | None = None) -> str | None:
    request_headers: dict[str, str] = {}
    for name, value in (headers or {}).items():
        if isinstance(value, list):
            value = ", ".join(str(item) for item in value)
        request_headers[str(name)] = str(value)
    request = urllib.request.Request(url, data=data, headers=request_headers, method="PUT")
    try:
        with _HTTPS_OPENER.open(request, timeout=300) as response:
            return response.headers.get("ETag")
    except urllib.error.HTTPError as exc:
        raise UploadError(f"storage.to byte upload failed (HTTP {exc.code})") from None
    except (urllib.error.URLError, TimeoutError, OSError):
        raise UploadError("storage.to byte upload could not be completed") from None


def _ensure_https_url(value: Any) -> str:
    if not isinstance(value, str) or len(value) > 8192:
        raise UploadError("storage.to returned an invalid HTTPS upload URL")
    parsed = urlsplit(value)
    host = (parsed.hostname or "").lower()
    trusted_host = host == "storage.to" or host == "r2.cloudflarestorage.com" or host.endswith(".r2.cloudflarestorage.com")
    if parsed.scheme != "https" or not trusted_host or parsed.username or parsed.password:
        raise UploadError("storage.to returned an invalid HTTPS upload URL")
    return value


def _ensure_share_url(value: Any) -> str:
    if not isinstance(value, str) or len(value) > 2048:
        raise UploadError("storage.to returned an invalid share URL")
    parsed = urlsplit(value)
    if parsed.scheme != "https" or parsed.hostname != "storage.to" or parsed.username or parsed.password:
        raise UploadError("storage.to returned an invalid share URL")
    return value


def upload_file(path: Path, token: str) -> dict[str, Any]:
    size = path.stat().st_size
    if size <= 0:
        raise UploadError(f"refusing to upload empty artifact: {path.name}")
    mime = "application/zip" if path.name.lower().endswith(".zip") else "application/octet-stream"
    init = api_request(
        "POST",
        "/upload/init",
        token,
        {"filename": path.name, "content_type": mime, "size": size},
    )
    r2_key = init.get("r2_key")
    if not isinstance(r2_key, str) or not r2_key or len(r2_key) > 512:
        raise UploadError("storage.to returned an invalid upload identifier")

    if init.get("type") == "single":
        if size > 50 * 1024 * 1024:
            raise UploadError("storage.to selected a single upload for an artifact over 50 MB")
        upload_url = _ensure_https_url(init.get("upload_url"))
        with path.open("rb") as source:
            _put(upload_url, source.read(), init.get("headers"))
    elif init.get("type") == "multipart":
        upload_id = init.get("upload_id")
        owner_token = init.get("owner_token")
        part_size = init.get("part_size")
        total_parts = init.get("total_parts")
        if (
            not isinstance(upload_id, str)
            or not upload_id
            or not isinstance(owner_token, str)
            or not owner_token
            or not isinstance(part_size, int)
            or part_size <= 0
            or part_size > 64 * 1024 * 1024
            or not isinstance(total_parts, int)
            or total_parts != (size + part_size - 1) // part_size
            or total_parts > MAX_PARTS
        ):
            raise UploadError("storage.to returned invalid multipart upload details")
        raw_urls = init.get("initial_urls", {})
        if not isinstance(raw_urls, dict):
            raise UploadError("storage.to returned invalid initial part URLs")
        part_urls = {int(number): _ensure_https_url(url) for number, url in raw_urls.items() if str(number).isdigit()}
        try:
            missing = [number for number in range(1, total_parts + 1) if number not in part_urls]
            for start in range(0, len(missing), 100):
                requested = missing[start : start + 100]
                result = api_request(
                    "POST",
                    "/upload/parts",
                    token,
                    {"upload_id": upload_id, "part_numbers": requested},
                    owner_token,
                )
                entries = result.get("part_urls")
                if not isinstance(entries, list):
                    raise UploadError("storage.to returned invalid multipart part URLs")
                for entry in entries:
                    if isinstance(entry, dict) and type(entry.get("partNumber")) is int and entry["partNumber"] in requested:
                        part_urls[entry["partNumber"]] = _ensure_https_url(entry.get("url"))
            if any(number not in part_urls for number in range(1, total_parts + 1)):
                raise UploadError("storage.to did not provide URLs for every multipart part")

            uploaded: list[dict[str, Any]] = []
            with path.open("rb") as source:
                for number in range(1, total_parts + 1):
                    data = source.read(min(part_size, size - (number - 1) * part_size))
                    etag = _put(part_urls[number], data)
                    if not etag:
                        raise UploadError(f"storage.to omitted the ETag for multipart part {number}")
                    uploaded.append({"partNumber": number, "etag": etag})
            api_request("POST", "/upload/complete-multipart", token, {"upload_id": upload_id, "parts": uploaded}, owner_token)
        except UploadError:
            try:
                api_request("POST", "/upload/abort", token, {"upload_id": upload_id}, owner_token)
            except UploadError:
                pass
            raise
    else:
        raise UploadError("storage.to returned an unsupported upload type")

    confirmed = api_request(
        "POST",
        "/upload/confirm",
        token,
        {"filename": path.name, "size": size, "content_type": mime, "r2_key": r2_key},
        init.get("owner_token") if isinstance(init.get("owner_token"), str) else None,
    )
    file = confirmed.get("file")
    if not isinstance(file, dict):
        raise UploadError("storage.to did not confirm the uploaded artifact")
    url = _ensure_share_url(file.get("url"))
    expires_at = file.get("expires_at")
    if expires_at is not None and not isinstance(expires_at, str):
        raise UploadError("storage.to returned an invalid expiry value")
    return {"filename": path.name, "size": size, "url": url, "expires_at": expires_at}


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--directory", required=True, type=Path, help="Directory containing release archives and checksums")
    parser.add_argument("--output", required=True, type=Path, help="Write the public URL index here")
    args = parser.parse_args()
    token = os.environ.get("STORAGE_TO_TOKEN", "").strip()
    if not token:
        raise UploadError("STORAGE_TO_TOKEN is not configured")
    if len(token) > 4096:
        raise UploadError("STORAGE_TO_TOKEN has an invalid size")
    directory = args.directory.resolve(strict=True)
    if not directory.is_dir():
        raise UploadError("artifact path is not a directory")
    user = api_request("GET", "/user", token)
    if type(user.get("is_premium")) is not bool:
        raise UploadError("storage.to did not return the account storage tier")
    paths = sorted(
        path for path in directory.iterdir()
        if path.is_file()
        and path.name.lower().endswith(RELEASE_SUFFIXES + (".sha256",))
        and "-symbols.zip" not in path.name.lower()
    )
    if not paths:
        raise UploadError("no release archives or SHA-256 sidecars were found")

    files: list[dict[str, Any]] = []
    for path in paths:
        files.append(upload_file(path, token))
        print(f"Uploaded {path.name}")
    manifest = {"schema": 1, "storage": "permanent" if user["is_premium"] else "temporary", "files": files}
    args.output.parent.mkdir(parents=True, exist_ok=True)
    temporary = args.output.with_suffix(args.output.suffix + ".tmp")
    temporary.write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")
    temporary.replace(args.output)
    print(f"Wrote public URL index to {args.output}")
    return 0


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except UploadError as error:
        print(f"storage.to upload failed: {error}", file=sys.stderr)
        raise SystemExit(1) from None
