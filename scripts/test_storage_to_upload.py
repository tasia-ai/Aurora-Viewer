import json
import os
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import storage_to_upload as uploader


class StorageUploadTests(unittest.TestCase):
    def test_free_account_upload_is_allowed_and_expiry_is_written_to_index(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            Path(root, "viewer.zip").write_bytes(b"archive")
            output = root / "urls.json"
            calls = []

            def api(_method, endpoint, *_args, **_kwargs):
                calls.append(endpoint)
                if endpoint == "/user":
                    return {"is_premium": False}
                if endpoint == "/upload/init":
                    return {"type": "single", "upload_url": "https://r2.cloudflarestorage.com/signed", "r2_key": "key"}
                return {"file": {"url": "https://storage.to/Abc123456", "expires_at": "2026-11-05T12:00:00Z"}}

            with (
                patch.object(sys, "argv", ["storage_to_upload.py", "--directory", str(root), "--output", str(output)]),
                patch.dict(os.environ, {"STORAGE_TO_TOKEN": "protected-test-token"}),
                patch.object(uploader, "api_request", side_effect=api),
                patch.object(uploader, "_put"),
            ):
                self.assertEqual(uploader.main(), 0)
            index = json.loads(output.read_text(encoding="utf-8"))
            self.assertEqual(index["storage"], "temporary")
            self.assertEqual(index["files"][0]["expires_at"], "2026-11-05T12:00:00Z")
            self.assertEqual(calls, ["/user", "/upload/init", "/upload/confirm"])

    def test_upload_url_must_be_https_and_have_no_embedded_credentials(self):
        signed = "https://r2.cloudflarestorage.com/upload"
        self.assertEqual(uploader._ensure_https_url(signed), signed)
        for url in (
            "http://r2.cloudflarestorage.com/upload",
            "https://user@r2.cloudflarestorage.com/upload",
            "https:///upload",
            "https://127.0.0.1/upload",
            "https://r2.example/upload",
        ):
            with self.subTest(url=url), self.assertRaises(uploader.UploadError):
                uploader._ensure_https_url(url)

    def test_share_links_must_use_the_exact_storage_to_host(self):
        link = "https://storage.to/Abc123456"
        self.assertEqual(uploader._ensure_share_url(link), link)
        for url in ("http://storage.to/Abc123456", "https://storage.to.evil.example/Abc123456", "https://user@storage.to/Abc123456"):
            with self.subTest(url=url), self.assertRaises(uploader.UploadError):
                uploader._ensure_share_url(url)

    def test_single_upload_confirms_a_public_url_without_persisting_owner_data(self):
        with tempfile.TemporaryDirectory() as directory:
            artifact = Path(directory, "viewer.zip")
            artifact.write_bytes(b"archive")
            requests = []

            def api(method, endpoint, token, payload=None, owner_token=None):
                requests.append((method, endpoint, payload, owner_token))
                if endpoint == "/upload/init":
                    return {"type": "single", "upload_url": "https://r2.cloudflarestorage.com/signed", "r2_key": "key"}
                return {"file": {"url": "https://storage.to/Abc123456", "expires_at": None}}

            with patch.object(uploader, "api_request", side_effect=api), patch.object(uploader, "_put") as put:
                result = uploader.upload_file(artifact, "not-logged")
            put.assert_called_once_with("https://r2.cloudflarestorage.com/signed", b"archive", None)
            self.assertEqual(result["url"], "https://storage.to/Abc123456")
            self.assertEqual([request[1] for request in requests], ["/upload/init", "/upload/confirm"])
            self.assertNotIn("not-logged", repr(result))

    def test_expiring_storage_expiry_is_preserved(self):
        with tempfile.TemporaryDirectory() as directory:
            artifact = Path(directory, "viewer.zip")
            artifact.write_bytes(b"archive")

            def api(_method, endpoint, *_args, **_kwargs):
                if endpoint == "/upload/init":
                    return {"type": "single", "upload_url": "https://r2.cloudflarestorage.com/signed", "r2_key": "key"}
                return {"file": {"url": "https://storage.to/Abc123456", "expires_at": "later"}}

            with patch.object(uploader, "api_request", side_effect=api), patch.object(uploader, "_put"):
                result = uploader.upload_file(artifact, "not-logged")
            self.assertEqual(result["expires_at"], "later")

    def test_large_upload_fetches_missing_part_urls_and_completes_in_order(self):
        part_size = 32 * 1024 * 1024
        with tempfile.TemporaryDirectory() as directory:
            artifact = Path(directory, "viewer.tar.gz")
            with artifact.open("wb") as stream:
                stream.truncate(50 * 1024 * 1024 + 1)
            requests = []
            uploaded = []

            def api(method, endpoint, token, payload=None, owner_token=None):
                requests.append((endpoint, payload, owner_token))
                if endpoint == "/upload/init":
                    return {
                        "type": "multipart",
                        "upload_id": "upload-id",
                        "r2_key": "key",
                        "owner_token": "owner-proof",
                        "part_size": part_size,
                        "total_parts": 2,
                        "initial_urls": {"1": "https://r2.cloudflarestorage.com/part-1"},
                    }
                if endpoint == "/upload/parts":
                    return {"part_urls": [{"partNumber": 2, "url": "https://r2.cloudflarestorage.com/part-2"}]}
                if endpoint == "/upload/confirm":
                    return {"file": {"url": "https://storage.to/Abc123456", "expires_at": None}}
                return {"success": True}

            def put(url, data, headers=None):
                uploaded.append((url, len(data)))
                return f'"etag-{len(uploaded)}"'

            with patch.object(uploader, "api_request", side_effect=api), patch.object(uploader, "_put", side_effect=put):
                uploader.upload_file(artifact, "not-logged")

            self.assertEqual(
                uploaded,
                [
                    ("https://r2.cloudflarestorage.com/part-1", part_size),
                    ("https://r2.cloudflarestorage.com/part-2", 18 * 1024 * 1024 + 1),
                ],
            )
            self.assertEqual(requests[1][0], "/upload/parts")
            self.assertEqual(requests[2][0], "/upload/complete-multipart")
            self.assertEqual(requests[2][2], "owner-proof")
            self.assertEqual(requests[3][0], "/upload/confirm")


if __name__ == "__main__":
    unittest.main()
