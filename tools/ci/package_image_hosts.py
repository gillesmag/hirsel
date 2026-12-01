#!/usr/bin/env python3
"""Compare package image digests across hosts (PKG L49).

    tools/ci/package_image_hosts.py HOST=DIGESTS.json HOST=DIGESTS.json...

Each file is what `package_l49_one_key_gives_equal_bytes_on_every_host`
wrote on one host: by image key, the image digest and each page's SHA-256.
Every host must hold the same keys, and for each key the same image digest
and the same pages with the same bytes. Exits 1 and names every difference.
"""
import json
import sys


def main(arguments):
    hosts = {}
    for argument in arguments:
        host, _, path = argument.partition("=")
        with open(path, encoding="utf-8") as file:
            hosts[host] = json.load(file)
    if len(hosts) < 2:
        raise SystemExit("name at least two hosts")
    (first, reference), *others = hosts.items()
    differences = []
    for host, images in others:
        for key in sorted(reference.keys() | images.keys()):
            if key not in images or key not in reference:
                owner = first if key in reference else host
                differences.append(f"key {key}: only on {owner}")
                continue
            a, b = reference[key], images[key]
            if a["image"] != b["image"]:
                differences.append(
                    f"key {key}: image {a['image']} on {first}, {b['image']} on {host}")
            for page in sorted(a["pages"].keys() | b["pages"].keys()):
                left, right = a["pages"].get(page), b["pages"].get(page)
                if left != right:
                    differences.append(
                        f"key {key} page {page}: {left} on {first}, {right} on {host}")
    for host, images in hosts.items():
        for key, image in sorted(images.items()):
            print(f"{host} {key} image {image['image']} pages {len(image['pages'])}")
    for difference in differences:
        print(f"DIFFERENT {difference}")
    return 1 if differences else 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
