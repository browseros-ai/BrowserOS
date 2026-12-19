#!/usr/bin/env python3
"""Cloudflare R2 client utilities for the BrowserOS build system."""

import json
import random
import time
from pathlib import Path
from typing import Callable, Dict, Optional
from urllib.parse import urlsplit

from .env import EnvConfig
from .utils import log_info, log_error, log_success, log_warning

try:
    import boto3
    from botocore.config import Config
    from botocore.exceptions import ClientError

    BOTO3_AVAILABLE = True
except ImportError:
    BOTO3_AVAILABLE = False


def get_r2_client(env: Optional[EnvConfig] = None):
    """Create a boto3 S3 client configured for R2."""
    if not BOTO3_AVAILABLE:
        log_error("boto3 not installed - run: pip install boto3")
        return None

    if env is None:
        env = EnvConfig()

    if not env.has_r2_config():
        log_error("R2 configuration not set")
        return None

    return boto3.client(
        "s3",
        endpoint_url=env.r2_endpoint_url,
        aws_access_key_id=env.r2_access_key_id,
        aws_secret_access_key=env.r2_secret_access_key,
        config=Config(
            signature_version="s3v4",
            retries={"max_attempts": 3, "mode": "standard"},
        ),
    )


def upload_file_to_r2(
    client,
    local_path: Path,
    r2_key: str,
    bucket: str,
) -> bool:
    """Upload one file to R2."""
    try:
        log_info(f"Uploading {local_path.name}...")
        client.upload_file(str(local_path), bucket, r2_key)
        log_success(f"Uploaded: {r2_key}")
        return True
    except Exception as e:
        log_error(f"Failed to upload {local_path.name}: {e}")
        return False


JSON_CAS_ATTEMPTS = 8


def update_json_in_r2(
    client,
    r2_key: str,
    bucket: str,
    update: Callable[[Optional[Dict]], Dict],
) -> Optional[Dict]:
    """Read-modify-write one JSON object as an R2 compare-and-swap.

    Parallel release lanes (Linux x64 and arm64 on separate runners) merge
    their own entries into one shared receipt. R2 honors If-Match and
    If-None-Match on PutObject, so a writer whose read went stale gets a 412,
    re-reads, and re-applies ``update`` instead of overwriting its sibling.
    ``update`` must therefore be a pure merge of the current document.
    Returns the stored document, or None when the write never landed.
    """
    for attempt in range(1, JSON_CAS_ATTEMPTS + 1):
        try:
            response = client.get_object(Bucket=bucket, Key=r2_key)
            current = json.loads(response["Body"].read().decode("utf-8"))
            condition = {"IfMatch": response["ETag"]}
        except client.exceptions.NoSuchKey:
            current = None
            condition = {"IfNoneMatch": "*"}
        except Exception as e:
            log_error(f"Failed to read {r2_key}: {e}")
            return None

        document = update(current)
        try:
            client.put_object(
                Bucket=bucket,
                Key=r2_key,
                Body=json.dumps(document, indent=2).encode("utf-8"),
                **condition,
            )
            log_success(f"Uploaded: {r2_key}")
            return document
        except ClientError as e:
            status = e.response.get("ResponseMetadata", {}).get("HTTPStatusCode")
            # 412: another writer replaced the object after our read. 409: a
            # concurrent conditional write to the same key was still in flight.
            if status not in (409, 412):
                log_error(f"Failed to upload {r2_key}: {e}")
                return None
        except Exception as e:
            log_error(f"Failed to upload {r2_key}: {e}")
            return None

        log_warning(
            f"{r2_key} changed concurrently; re-reading and merging "
            f"(attempt {attempt}/{JSON_CAS_ATTEMPTS})"
        )
        # Jitter keeps two lanes that collided from colliding again in lockstep.
        time.sleep(random.uniform(0.5, 2.0))

    log_error(f"Gave up updating {r2_key} after {JSON_CAS_ATTEMPTS} conflicts")
    return None


def download_file_from_r2(
    client,
    r2_key: str,
    dest_path: Path,
    bucket: str,
    expected_etag: Optional[str] = None,
) -> bool:
    """Download one file from R2."""
    try:
        log_info(f"Downloading {r2_key}...")
        dest_path.parent.mkdir(parents=True, exist_ok=True)
        if expected_etag:
            response = client.get_object(
                Bucket=bucket,
                Key=r2_key,
                IfMatch=expected_etag,
            )
            body = response["Body"]
            try:
                with dest_path.open("wb") as output:
                    for chunk in iter(lambda: body.read(1024 * 1024), b""):
                        output.write(chunk)
            finally:
                body.close()
        else:
            client.download_file(bucket, r2_key, str(dest_path))
        log_success(f"Downloaded: {dest_path.name}")
        return True
    except Exception as e:
        log_error(f"Failed to download {r2_key}: {e}")
        return False


def download_from_r2(
    r2_key: str,
    dest_path: Path,
    bucket: Optional[str] = None,
    env: Optional[EnvConfig] = None,
) -> bool:
    """Download one file from R2 using environment configuration."""
    if not BOTO3_AVAILABLE:
        log_error("boto3 not installed")
        return False

    if env is None:
        env = EnvConfig()

    if not env.has_r2_config():
        log_error("R2 configuration not set")
        return False

    client = get_r2_client(env)
    if not client:
        return False

    bucket = bucket or env.r2_bucket
    return download_file_from_r2(client, r2_key, dest_path, bucket)


def require_https_release_url(url: object) -> None:
    """Refuse insecure release links before a consumer can request or publish one."""
    if not isinstance(url, str) or not url.isprintable():
        raise ValueError("Release URL must be an HTTPS URL")
    parsed = urlsplit(url)
    if (
        parsed.scheme != "https"
        or not parsed.hostname
        or parsed.username is not None
        or "\\" in url
        or any(char.isspace() for char in url)
    ):
        raise ValueError("Release URLs must use HTTPS with a host and no credentials")


def get_release_json(
    version: str,
    platform: str,
    env: Optional[EnvConfig] = None,
    product_id: str = "browseros",
    *,
    omit_unsafe_urls: bool = False,
) -> Optional[Dict]:
    """Fetch a receipt. Only read-only listings may omit unusable links."""
    if not BOTO3_AVAILABLE:
        log_error("boto3 not installed")
        return None

    if env is None:
        env = EnvConfig()

    if not env.has_r2_config():
        log_error("R2 configuration not set")
        return None

    client = get_r2_client(env)
    if not client:
        return None

    keys = [f"releases/{product_id}/{version}/{platform}/release.json"]
    if product_id == "browseros":
        keys.append(f"releases/{version}/{platform}/release.json")

    for r2_key in keys:
        try:
            response = client.get_object(Bucket=env.r2_bucket, Key=r2_key)
            content = response["Body"].read().decode("utf-8")
            release = json.loads(content)
        except client.exceptions.NoSuchKey:
            continue
        except Exception as e:
            log_error(f"Failed to fetch release.json: {e}")
            return None
        for artifact in release["artifacts"].values():
            try:
                require_https_release_url(artifact.get("url"))
            except ValueError:
                if not omit_unsafe_urls:
                    raise
                artifact.pop("url", None)
        return release

    log_warning(f"release.json not found: {keys[0]}")
    return None
