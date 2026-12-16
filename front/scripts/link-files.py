#!/usr/bin/env python3
"""Writes the two files that let an invitation link (https://<host>/i/<token>) open the mobile
app instead of the browser, from the owner's values:

    front/scripts/link-files.py --host todo.example.org --out ./well-known \\
        --android-package dev.familytodo.family_todo --android-sha256 AA:BB:...:FF \\
        --apple-team ABCDE12345 --apple-bundle org.example.todo

    <out>/assetlinks.json               Android App Links   (serve at https://<host>/.well-known/)
    <out>/apple-app-site-association    iOS universal links (the same place, as application/json,
                                                             without a redirect)

and prints what goes into the apps: the Android build argument and the iOS entitlement. Either
platform may be left out. Nothing here is a secret; all of it needs the owner's domain, signing
certificate and Apple team, which is why the files are generated and not committed.
"""

import argparse
import json
import re
import sys
from pathlib import Path

LINK_PATH = "/i/*"


def asset_links(package: str, fingerprints: list[str]) -> list[dict]:
    return [
        {
            "relation": ["delegate_permission/common.handle_all_urls"],
            "target": {
                "namespace": "android_app",
                "package_name": package,
                "sha256_cert_fingerprints": fingerprints,
            },
        }
    ]


def apple_association(team: str, bundle: str) -> dict:
    # only the invitation links open the app: every other page of the site stays in the browser
    return {"applinks": {"details": [{"appIDs": [f"{team}.{bundle}"], "components": [{"/": LINK_PATH}]}]}}


def checked(args: argparse.Namespace) -> None:
    if not re.fullmatch(r"(?!-)[A-Za-z0-9-]{1,63}(\.[A-Za-z0-9-]{1,63})+", args.host):
        sys.exit(f"--host: a host name such as todo.example.org, not {args.host!r} (no scheme, no path)")
    for fingerprint in args.android_sha256:
        if not re.fullmatch(r"([0-9A-F]{2}:){31}[0-9A-F]{2}", fingerprint):
            sys.exit("--android-sha256: the signing certificate's SHA-256 as 32 pairs AA:BB:... (keytool -list -v)")
    if bool(args.android_package) != bool(args.android_sha256):
        sys.exit("give --android-package and --android-sha256 together")
    if bool(args.apple_team) != bool(args.apple_bundle):
        sys.exit("give --apple-team and --apple-bundle together")
    if args.apple_team and not re.fullmatch(r"[A-Z0-9]{10}", args.apple_team):
        sys.exit("--apple-team: the 10 characters of the Apple team id")
    if not args.android_package and not args.apple_team:
        sys.exit("nothing to write: give the Android or the Apple values (or both)")


def main(argv: list[str] | None = None) -> None:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--host", required=True, help="the web app's public host name (of WEB_BASE_URL)")
    parser.add_argument("--out", required=True, type=Path, help="the directory to write into")
    parser.add_argument("--android-package", default="")
    parser.add_argument("--android-sha256", action="append", default=[], help="may be given more than once")
    parser.add_argument("--apple-team", default="")
    parser.add_argument("--apple-bundle", default="")
    args = parser.parse_args(argv)
    checked(args)

    args.out.mkdir(parents=True, exist_ok=True)
    served = f"https://{args.host}/.well-known/"
    if args.android_package:
        (args.out / "assetlinks.json").write_text(
            json.dumps(asset_links(args.android_package, args.android_sha256), indent=2) + "\n"
        )
        print(f"{args.out / 'assetlinks.json'}: serve it as {served}assetlinks.json")
        print(f"  Android: flutter build apk --android-project-arg LINK_HOST={args.host}")
    if args.apple_team:
        (args.out / "apple-app-site-association").write_text(
            json.dumps(apple_association(args.apple_team, args.apple_bundle), indent=2) + "\n"
        )
        print(f"{args.out / 'apple-app-site-association'}: serve it as {served}apple-app-site-association")
        print("  (Content-Type application/json, no redirect)")
        print(f"  iOS: in Xcode, Runner > Signing & Capabilities > Associated Domains: applinks:{args.host}")


if __name__ == "__main__":
    main()
