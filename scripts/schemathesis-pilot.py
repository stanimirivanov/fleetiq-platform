# /// script
# requires-python = ">=3.12"
# dependencies = ["requests", "schemathesis==4.32.4"]
# ///

"""Validate fixed tenant administration exchanges captured by the router pilot."""

from contextlib import contextmanager
import json
import platform
from pathlib import Path
import sys
from time import perf_counter

import requests
import schemathesis


TENANTS = "/api/v1/admin/tenants"
BUNDLE = Path(__file__).resolve().parents[1] / "contracts/http/dist/openapi.json"


def response(method, status, content_type, body):
    return schemathesis.Response(
        status_code=status,
        headers={"content-type": [content_type]},
        content=json.dumps(body).encode(),
        request=requests.Request(method, f"https://contract-pilot.invalid{TENANTS}").prepare(),
        elapsed=0.0,
        verify=True,
    )


@contextmanager
def validating(stage):
    try:
        yield
    except Exception as error:
        sys.exit(f"Pilot validation failed during {stage} ({type(error).__name__})")


def main():
    with validating("capture loading"):
        capture = json.load(sys.stdin)
    started = perf_counter()
    with validating("bundle and operation setup"):
        schema = schemathesis.openapi.from_path(BUNDLE)
        provision = schema[TENANTS]["POST"]
        catalogue = schema[TENANTS]["GET"]

        request_body = next(provision.get_bodies_for_media_type("application/json"))
    checking = perf_counter()
    requests_to_check = (
        ("provision_request", True),
        ("invalid_identifier", False),
        # Python's whitespace class excludes U+FEFF. Record this divergence.
        ("bom_identifier", True),
    )
    responses_to_check = (
        ("POST", provision, 201, "provision_response", True),
        ("POST", provision, 201, "invalid_outcome", False),
        ("GET", catalogue, 200, "catalogue_response", True),
        ("GET", catalogue, 200, "invalid_state", False),
        ("GET", catalogue, 200, "missing_cursor", False),
    )
    names = {name for name, _ in requests_to_check}
    names.update(name for _, _, _, name, _ in responses_to_check)
    if not isinstance(capture, dict) or names != capture.keys():
        sys.exit("Unexpected pilot case set")

    for name, expected in requests_to_check:
        with validating(name):
            valid = request_body.is_valid(capture[name])
        print(f"Schemathesis POST request {name} valid={valid}")
        if valid != expected:
            sys.exit(f"Unexpected provisionTenant request validity for {name}")

    for method, operation, status, name, expected in responses_to_check:
        with validating(name):
            saved = capture[name]
            if saved["status"] != status or saved["content_type"] != "application/json":
                sys.exit(f"{operation.label} returned an unexpected status or media type")
            valid = operation.is_valid_response(response(method, **saved))
        print(f"Schemathesis {method} {status} {name} valid={valid}")
        if valid != expected:
            sys.exit(f"Unexpected {operation.label} response validity for {name}")

    finished = perf_counter()
    with validating("catalogue read-back"):
        requested = capture["provision_request"]
        provisioned = capture["provision_response"]["body"]
        listed = capture["catalogue_response"]["body"]
        expected_tenant = {"tenant_id": requested["tenant_id"], "state": "active"}
        if provisioned["outcome"] != "provisioned" or expected_tenant not in listed["tenants"]:
            sys.exit("Newly provisioned tenant was not active in catalogue read-back")

    print(f"Schemathesis bundle and operation setup: {checking - started:.6f}s, "
          f"case checks: {finished - checking:.6f}s")
    print(f"Schemathesis {schemathesis.__version__} on Python {platform.python_version()}")
    print("POST 201 and GET 200 schemas passed with the requested tenant active in read-back")
    print("Negative control: GET 200 rejected after removing required next_after")


if __name__ == "__main__":
    main()
