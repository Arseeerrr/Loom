import argparse
import json
from pathlib import Path
import random
import subprocess
import sys
import tempfile
from unittest.mock import patch

from check_random_pages import fixture, prepare_steps
from picture_catalog import picture_key
from pixels import page
from replay import prepare
from sample_pictures import landscape


def decorate(seed, source, scenario):
    rng = random.Random(seed)
    first, second = rng.sample(["Loom", "Привет", "مرحبا", "שלום", "東京", "สวัสดี", "é🙂"], 2)
    small, large = rng.randrange(10, 15), rng.randrange(16, 24)
    size = rng.choice([16, 21, 32, 38])
    duration = rng.choice([0.2, 0.3, 0.4])
    card = f'''    HStack(spacing: {rng.randrange(2, 10)}) {{
        Image("landscape").frame(width: {size}, height: {size})
        Text("{first}").font(size: {small})
        if shown {{
            ZStack {{
                Text("{second}").font(size: {large})
            }}.transition("fade/{duration}/linear|fade/{duration}/linear")
        }}
    }}.frame(width: {rng.randrange(100, 230)}, height: {rng.randrange(28, 54)})
        .background("{rng.choice(["#7559c8", "#336699", "#eaa456"])}")
        .cornerRadius({rng.randrange(1, 16)})
        .border("#35dd99", width: {rng.choice([0.5, 1, 2, 3])})
        .clip()
        .shadow(radius: {rng.randrange(1, 6)})
        .opacity({rng.choice([0.4, 0.75, 1])})
'''
    header, children = source.split("    HStack {", 1)
    source = header.replace("state rows", "state shown = true\nstate rows", 1) + card + "    HStack {" + children
    actions = list(scenario["actions"])
    actions[2:2] = [{"advance": 400}, {"set": {"shown": False}}, {"advance": 75},
                    {"set": {"shown": True}}, {"advance": 50}, {"set": {"shown": False}},
                    {"advance": 100}, {"advance": 400}]
    return source, dict(scenario, direction="rtl" if seed & 1 else "ltr",
                        theme="dark" if seed & 2 else "light", actions=actions)


def pictures(root):
    for scale in (1, 2):
        for mode in ("day", "night"):
            folder = root / "bundles/0" / str(scale) / mode
            folder.mkdir(parents=True)
            (folder / picture_key(dict(name="landscape"))).write_bytes(landscape("landscape", mode, scale))


def replay(swift, native, source, scenario, libraries=None, fault=False):
    with tempfile.TemporaryDirectory() as temp:
        root = Path(temp)
        path = root / "page.loom"
        path.write_text(source, encoding="utf-8")
        path.with_suffix(".mock.json").write_text(json.dumps(scenario))
        if libraries:
            path.with_suffix(".libraries.json").write_bytes(libraries)
        bundle = root / "0"
        steps = prepare_steps(swift, path, bundle, scenario["actions"])
        row = dict(page=str(path), bundle=str(bundle), recorded=True)
        folder = root / "projection/0"
        folder.mkdir(parents=True)
        prepare(swift, row, folder, root / "telegram/profile")
        if fault:
            actions = [{"set": {"changed": True}}, *scenario["actions"][1:]]
            (bundle / "page.mock.json").write_text(json.dumps(dict(scenario, actions=actions)))
        result = page(row, swift, native, 120, root, count_pixels=True)
        differences = []
        for scale in (1, 2):
            frame = result.get(str(scale), result)
            if (frame.get("steps") != steps or frame.get("unboundMedia")
                    or (frame["status"] == "equal" and not frame["nonuniformFrames"])
                    or frame["status"] not in ("equal", "different")):
                raise ValueError(f"{scale}x capture: {frame}")
            differences.extend(dict(d, scale=scale) for d in frame.get("differences", []))
        return sorted(differences, key=lambda d: (d["step"], d["scale"]))


def check_fault(swift, native):
    source = '''state changed = false
ZStack {
    Rect().fill("#111111").frame(width: 32, height: 24)
    Rect().fill(changed ? "#cc3300" : "#00cc99").frame(width: 8, height: 6)
}'''
    scenario = dict(width=32, height=24, actions=[
        {"set": {"changed": False}}, {"advance": 200}, {"set": {"changed": False}}])
    found = replay(swift, native, source, scenario, fault=True)
    if [(d["step"], d["scale"], d["pixels"]) for d in found] != [
            (step, scale, 48 * scale * scale) for step in (1, 2) for scale in (1, 2)]:
        raise ValueError(f"expected a changed 8×6 rectangle at steps 1 and 2: {found}")


def check(generator, swift, native, seed):
    with tempfile.TemporaryDirectory() as temp:
        path, scenario = fixture(generator, Path(temp) / "source", seed)
        source, scenario = decorate(seed, path.read_text(encoding="utf-8"), scenario)
        libraries = path.with_suffix(".libraries.json").read_bytes()
    differences = replay(swift, native, source, scenario, libraries)
    for difference in differences:
        print(json.dumps(dict(seed=seed, **difference)), flush=True)
    return not differences


def main():
    parser = argparse.ArgumentParser()
    for name in ("generator", "swift", "native"):
        parser.add_argument(name, type=Path)
    parser.add_argument("first", type=int, nargs="?")
    parser.add_argument("last", type=int, nargs="?")
    args = parser.parse_args()
    if args.first is None:
        args.first, args.last = 1, 300
    elif args.last is None:
        args.last = args.first
    if not 0 <= args.first <= args.last < 2**64:
        parser.error("expected an inclusive range of unsigned 64-bit seeds")
    generator, swift, native = (path.resolve(strict=True) for path in (args.generator, args.swift, args.native))
    with tempfile.TemporaryDirectory() as temp, patch.dict(
            "os.environ", LOOM_PROOF_PICTURE_CATALOG=temp, LOOM_PROOF_ACTIVE="1"):
        pictures(Path(temp))
        check_fault(swift, native)
        same = errors = 0
        seeds = range(args.first, args.last + 1)
        for seed in seeds:
            try:
                same += check(generator, swift, native, seed)
            except (ValueError, subprocess.SubprocessError) as exc:
                detail = getattr(exc, "stderr", None)
                print(json.dumps(dict(seed=seed, error=detail.decode(errors="replace") if detail else str(exc))), flush=True)
                errors += 1
        print(f"{same} of {len(seeds)} pages match, {errors} unavailable", file=sys.stderr)
        return int(same != len(seeds))


if __name__ == "__main__":
    raise SystemExit(main())
