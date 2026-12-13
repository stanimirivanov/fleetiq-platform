# /// script
# requires-python = ">=3.12"
# dependencies = ["requests", "schemathesis==4.32.4"]
# ///

"""Validate fixed tenant administration exchanges captured by the router pilot."""

import json
import platform
from pathlib import Path
import sys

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


def main():
    schema = schemathesis.openapi.from_path(BUNDLE)
    provision = schema[TENANTS]["POST"]
    catalogue = schema[TENANTS]["GET"]
    capture = json.load(sys.stdin)

    request_body = next(provision.get_bodies_for_media_type("application/json"))
    requested = capture["provision_request"]
    if not request_body.is_valid(requested):
        sys.exit("provisionTenant request violated its JSON schema")

    for method, operation, status, saved in (
        ("POST", provision, 201, capture["provision_response"]),
        ("GET", catalogue, 200, capture["catalogue_response"]),
    ):
        if saved["status"] != status or saved["content_type"] != "application/json":
            sys.exit(f"{operation.label} returned an unexpected status or media type")
        if not operation.is_valid_response(response(method, **saved)):
            sys.exit(f"{operation.label} response violated its JSON schema")

    provisioned = capture["provision_response"]["body"]
    listed = capture["catalogue_response"]["body"]
    expected_tenant = {"tenant_id": requested["tenant_id"], "state": "active"}
    if provisioned["outcome"] != "provisioned" or expected_tenant not in listed["tenants"]:
        sys.exit("Newly provisioned tenant was not active in catalogue read-back")

    altered = listed.copy()
    del altered["next_after"]
    if catalogue.is_valid_response(response("GET", 200, "application/json", altered)):
        sys.exit("Negative control unexpectedly accepted a missing next_after")

    print(f"Schemathesis {schemathesis.__version__} on Python {platform.python_version()}")
    print("POST 201 and GET 200 schemas passed with the requested tenant active in read-back")
    print("Negative control: GET 200 rejected after removing required next_after")


if __name__ == "__main__":
    main()
