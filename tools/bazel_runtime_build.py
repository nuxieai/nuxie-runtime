#!/usr/bin/env python3
"""Direct Rust distribution builds and their configured Bazel input evidence."""

from __future__ import annotations

import argparse
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import re
import shutil
import struct
import subprocess
import sys
import tempfile
import tomllib
import uuid

try:
    from .bazel_cache import startup_options
except ImportError:
    from bazel_cache import startup_options

BAZEL_VERSION = "9.3.0"
RUST_VERSION = "1.94.1"
ANDROID_NDK_VERSION = "29.0.14206865"
ANDROID_API_LEVEL = "23"
ANDROID_LOAD_ALIGNMENT = 0x4000
ANDROID_TARGETS = {
    "aarch64-linux-android": 183,
    "x86_64-linux-android": 62,
}
ANDROID_LABEL = "//crates/nux-capi:nux-capi__android__cdylib"
APPLE_LABEL = "//crates/nux-apple-product-extension:nux-apple-product-extension__apple__staticlib"
PROVENANCE_KEYS = (
    "NUX_RUNTIME_SOURCE_REVISION", "NUX_RUNTIME_BUILD_INPUTS_HASH",
    "NUX_RUNTIME_CONTRACT_FINGERPRINT", "NUX_RUNTIME_BUILD_PROFILE",
    "NUX_RUNTIME_RUSTC_VERSION", "NUX_RUNTIME_DISTRIBUTION_ROOT_PACKAGE",
)
PROVENANCE_RECORD = re.compile(rb'\{"schemaVersion":6,"rootPackage":"nux-capi"[^{}\r\n]*\}')


def pool_router(startup):
    if (any(os.environ.get(key) == value for key, value in
            (("NUXIE_EXECUTION", "local"), ("NUXIE_HOMELAB", "0"), ("_NUXIE_POOL_NESTED", "1"), ("BUILDKITE", "true")))
            or os.environ.get("BUILDKITE_JOB_ID")
            or os.environ.get("NUXIE_CI_RUNNER_POLICY_VERSION") == "2"):
        return None
    router = Path.home() / ".local/share/nuxie-homelab/rust/route.py"
    if not router.is_file() or not (Path.home() / ".config/nuxie/homelab-cluster.json").is_file():
        return None
    spec = importlib.util.spec_from_file_location("nuxie_installed_pool_route", router)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    compatible = getattr(module, "runtime_run_compatible", None)
    return module if compatible and compatible(startup) else None


def _expected_platform_for_host(host):
    if host.endswith("-apple-darwin"):
        return "macos"
    if "-unknown-linux-" in host:
        return "linux"
    if "-pc-windows-" in host:
        return "windows"
    raise ValueError(f"unsupported attested rustc host triple: {host}")


def _local_platform():
    if sys.platform == "darwin":
        return "macos"
    if sys.platform.startswith("linux"):
        return "linux"
    if sys.platform == "win32":
        return "windows"
    return sys.platform


def _parse_android_provenance(provenance_env=None):
    """Validate Android provenance environment variables and extract the attested host OS."""
    env = provenance_env or {}
    present = [key for key in PROVENANCE_KEYS if key in env]
    if not present:
        return None
    root_package = env.get("NUX_RUNTIME_DISTRIBUTION_ROOT_PACKAGE")
    if root_package and root_package != "nux-capi":
        raise ValueError(f"unsupported Android distribution root package: {root_package!r}")
    missing = [key for key in PROVENANCE_KEYS if not env.get(key)]
    if missing:
        raise ValueError(
            f"partial Android provenance environment cannot be verified; missing: {', '.join(missing)}"
        )
    rustc_version = env["NUX_RUNTIME_RUSTC_VERSION"]
    match = re.search(r"\bhost:\s*(\S+)", rustc_version)
    if match is None:
        raise ValueError(
            f"NUX_RUNTIME_RUSTC_VERSION must include an attested host triple ('host: <triple>'): {rustc_version!r}"
        )
    host = match.group(1)
    return {
        "host": host,
        "platform": _expected_platform_for_host(host),
        "env": env,
    }


def _ndk_path_is_pool_compatible(flags=None, env=None):
    """Pool routers derive the NDK version from the ANDROID_NDK_HOME path basename."""
    for flag in flags or ():
        if flag.startswith("--repo_env=ANDROID_NDK_HOME="):
            ndk_value = flag.split("=", 2)[2]
            return Path(ndk_value).name == ANDROID_NDK_VERSION
    if env is not None:
        ndk_value = env.get("ANDROID_NDK_HOME") or env.get("ANDROID_NDK_ROOT")
        if ndk_value:
            return Path(ndk_value).resolve().name == ANDROID_NDK_VERSION
    return True


def verify_pooled_host_platform(selected, homelab_root, provenance_env=None):
    """Fail-closed check that a pooled build executed on the OS attested in NUX_RUNTIME_RUSTC_VERSION."""
    env = provenance_env or {}
    if not any(key in env for key in PROVENANCE_KEYS):
        return
    rustc_version = env.get("NUX_RUNTIME_RUSTC_VERSION", "")
    match = re.search(r"\bhost:\s*(\S+)", rustc_version)
    if match is None:
        raise ValueError(
            f"NUX_RUNTIME_RUSTC_VERSION must include an attested host triple ('host: <triple>'): {rustc_version!r}"
        )
    host = match.group(1)
    expected_platform = _expected_platform_for_host(host)
    resolved = Path(selected).resolve()
    homelab_resolved = Path(homelab_root).resolve() if homelab_root is not None else None
    if homelab_resolved is not None and resolved.is_relative_to(homelab_resolved):
        relative = resolved.relative_to(homelab_resolved)
        if len(relative.parts) < 2:
            raise ValueError(f"pooled artifact path missing homelab run directory: {selected}")
        report_path = homelab_resolved / relative.parts[0] / "evidence/report.json"
        if not report_path.is_file() or report_path.is_symlink():
            raise ValueError(
                f"pooled build missing evidence report required to verify attested rustc host {host!r}: {report_path}"
            )
        try:
            report = json.loads(report_path.read_text(encoding="utf-8"))
        except (OSError, UnicodeDecodeError, json.JSONDecodeError) as error:
            raise ValueError(f"pooled build evidence report is malformed: {report_path}") from error
        invocation = report.get("invocation") if isinstance(report, dict) else None
        actual_platform = invocation.get("platform") if isinstance(invocation, dict) else None
        if not isinstance(actual_platform, str) or not actual_platform:
            raise ValueError(f"pooled build evidence report missing invocation.platform: {report_path}")
    else:
        actual_platform = _local_platform()
    if actual_platform != expected_platform:
        raise ValueError(
            f"pooled build executed on {actual_platform!r} but NUX_RUNTIME_RUSTC_VERSION attests "
            f"host {host!r} (expected platform {expected_platform!r})"
        )


def verify_android_artifact(path, target, provenance_env=None):
    """Fail-closed verification for returned Android shared libraries and embedded provenance."""
    if target not in ANDROID_TARGETS:
        raise ValueError(f"unsupported Android target: {target}")
    path = Path(path)
    if not path.is_file() or path.is_symlink():
        raise ValueError(f"returned Android artifact must be an ordinary file: {path}")
    data = path.read_bytes()
    if len(data) < 64 or data[:4] != b"\x7fELF" or data[4] != 2 or data[5] != 1 or data[6] != 1:
        raise ValueError(f"returned Android artifact is not a little-endian ELF64 object: {path}")
    elf_type, machine = struct.unpack_from("<HH", data, 16)
    if elf_type != 3 or machine != ANDROID_TARGETS[target]:
        raise ValueError(
            f"returned Android artifact has wrong ELF type/arch for {target}: type={elf_type}, machine={machine}"
        )
    phoff = struct.unpack_from("<Q", data, 32)[0]
    phentsize, phnum = struct.unpack_from("<HH", data, 54)
    if phentsize < 56 or phnum == 0 or phoff < 64 or phoff + phentsize * phnum > len(data):
        raise ValueError(f"returned Android artifact has malformed ELF program headers: {path}")
    load_count = 0
    total_filesz = 0
    for index in range(phnum):
        entry = phoff + index * phentsize
        if struct.unpack_from("<I", data, entry)[0] != 1:
            continue
        load_count += 1
        offset, vaddr, _paddr, filesz, memsz, align = struct.unpack_from("<QQQQQQ", data, entry + 8)
        if align < ANDROID_LOAD_ALIGNMENT or (align & (align - 1)) != 0:
            raise ValueError(f"returned Android artifact LOAD alignment {align:#x} below 16 KiB")
        if offset % ANDROID_LOAD_ALIGNMENT != vaddr % ANDROID_LOAD_ALIGNMENT:
            raise ValueError("returned Android artifact LOAD offset/vaddr not 16 KiB congruent")
        if filesz > memsz:
            raise ValueError(
                f"returned Android artifact LOAD p_filesz ({filesz}) exceeds p_memsz ({memsz})"
            )
        if offset + filesz > len(data):
            raise ValueError(
                f"returned Android artifact LOAD segment extends past EOF ({offset + filesz} > {len(data)})"
            )
        total_filesz += filesz
    if load_count == 0:
        raise ValueError(f"returned Android artifact has no ELF LOAD segments: {path}")
    if total_filesz == 0:
        raise ValueError(f"returned Android artifact has empty ELF LOAD segments: {path}")
    attested = _parse_android_provenance(provenance_env)
    if attested is not None:
        env = attested["env"]
        matches = PROVENANCE_RECORD.findall(data)
        if len(matches) != 1:
            raise ValueError(
                f"returned Android artifact must embed one schema-6 provenance record; found {len(matches)}"
            )
        try:
            actual = json.loads(matches[0].decode("utf-8"))
        except (UnicodeDecodeError, json.JSONDecodeError) as error:
            raise ValueError("returned Android artifact contains malformed provenance") from error
        expected = {
            "schemaVersion": 6,
            "rootPackage": "nux-capi",
            "buildSourceRevision": env["NUX_RUNTIME_SOURCE_REVISION"],
            "target": target,
            "profile": env["NUX_RUNTIME_BUILD_PROFILE"],
            "rustc": env["NUX_RUNTIME_RUSTC_VERSION"].replace('"', ""),
            "buildInputsHash": env["NUX_RUNTIME_BUILD_INPUTS_HASH"],
            "contractFingerprint": env["NUX_RUNTIME_CONTRACT_FINGERPRINT"],
        }
        mismatches = [key for key, value in expected.items() if actual.get(key) != value]
        if mismatches:
            raise ValueError(f"returned Android artifact provenance mismatch: {', '.join(sorted(mismatches))}")


def canonical(document):
    return (json.dumps(document, sort_keys=True, separators=(",", ":")) + "\n").encode()


def digest(path):
    return hashlib.sha256(Path(path).read_bytes()).hexdigest()


def retain_packaging_tool(source, destination):
    """A distribution owns tools it uses after its pool builds return."""
    source, destination = Path(source), Path(destination)
    if not source.is_file() or not os.access(source, os.X_OK):
        raise ValueError(f"selected packaging tool is not executable: {source}")
    expected = digest(source)
    destination.parent.mkdir(parents=True, exist_ok=True)
    pending = None
    try:
        with tempfile.NamedTemporaryFile(dir=destination.parent, delete=False) as stream:
            pending = Path(stream.name)
            with source.open("rb") as tool:
                shutil.copyfileobj(tool, stream)
            stream.flush()
            os.fsync(stream.fileno())
        pending.chmod(0o755)
        if digest(pending) != expected:
            raise ValueError("selected packaging tool changed while being retained")
        pending.replace(destination)
        return destination
    finally:
        if pending is not None:
            pending.unlink(missing_ok=True)


def tree_digest(root):
    root = Path(root)
    records = [{"path": path.relative_to(root).as_posix(), "sha256": digest(path)}
               for path in sorted(root.rglob("*")) if path.is_file()
               and path.name not in (".cargo-ok",) and "__pycache__" not in path.parts]
    if not records:
        raise ValueError(f"empty toolchain/source directory: {root}")
    return hashlib.sha256(canonical(records)).hexdigest()


class BazelRuntime:
    def __init__(self, repo_root):
        self.root = Path(repo_root).resolve()
        self.pool_invocation = str(uuid.uuid4())
        if os.environ.get("NUXIE_CI_RUNNER_POLICY_VERSION") == "2" and os.environ.get("NUXIE_BAZEL_OUTPUT_BASE"):
            raise ValueError("Output isolation is constrained by installed runner policy")
        configured = os.environ.get("NUXIE_BAZEL_BIN")
        candidates = [configured] if configured else [
            str(self.root / "target/bazel-tools/node_modules/.bin/bazelisk"),
            str(self.root / "node_modules/.bin/bazelisk"),
            str(self.root.parent.parent / "node_modules/.bin/bazelisk"),
            shutil.which("bazelisk"), shutil.which("bazel"),
        ]
        self.executable = next((Path(item).resolve() for item in candidates
                                if item and Path(item).is_file()), None)
        if self.executable is None:
            raise ValueError("Bazelisk is required; it reads the pinned .bazelversion")
        self.startup = ["--nosystem_rc", "--nohome_rc", *startup_options(self.root)]
        output_root = os.environ.get("NUXIE_BAZEL_OUTPUT_USER_ROOT")
        if output_root:
            if not Path(output_root).is_absolute():
                raise ValueError("NUXIE_BAZEL_OUTPUT_USER_ROOT must be absolute")
            self.startup.append(f"--output_user_root={output_root}")
        output_base = os.environ.get("NUXIE_BAZEL_OUTPUT_BASE")
        if output_base:
            if not Path(output_base).is_absolute():
                raise ValueError("NUXIE_BAZEL_OUTPUT_BASE must be absolute")
            self.startup.append(f"--output_base={output_base}")
        if os.environ.get("NUXIE_BAZEL_BATCH", os.environ.get("CI", "0")) == "1":
            self.startup.append("--batch")
        if self.run("info", "release").strip() != f"release {BAZEL_VERSION}":
            raise ValueError(f"runtime distributions require Bazel {BAZEL_VERSION}")
        self.execroot = Path(self.run("info", "execution_root").strip())
        self.external_root = Path(self.run("info", "output_base").strip()) / "external"
        self.installbase = Path(self.run("info", "install_base").strip())

    def pool_build_enabled(self, target, *, flags=None, provenance_env=None):
        if target not in ANDROID_TARGETS:
            return False
        env = os.environ if provenance_env is None else provenance_env
        attested = _parse_android_provenance(env)
        if not _ndk_path_is_pool_compatible(flags=flags, env=env):
            return False
        startup = getattr(self, "startup", None)
        if startup is None:
            return False
        router = pool_router(startup)
        if router is None:
            return False
        required_version = 2 if attested is not None else 1
        return getattr(router, "runtime_android_build_supported", 0) >= required_version

    def run(self, command, *arguments, routed=False):
        if os.environ.get("NUXIE_CI_RUNNER_POLICY_VERSION") == "2":
            invocation = ["/bin/bash", str(self.root / "tools/bazel/bazel.sh"), command, *arguments]
            environment = dict(os.environ, NUXIE_BAZEL_BIN=str(self.executable))
        elif routed:
            router = Path.home() / ".local/share/nuxie-homelab/rust/route.py"
            invocation = [sys.executable, "-I", str(router), str(self.executable), *self.startup, command, *arguments]
            environment = dict(os.environ)
        else:
            invocation = [str(self.executable), *self.startup, command, *arguments]
            environment = dict(os.environ)
        if not hasattr(self, "pool_invocation"):
            self.pool_invocation = str(uuid.uuid4())
        environment["NUXIE_HOMELAB_RUNTIME_INVOCATION"] = self.pool_invocation
        result = subprocess.run(invocation, env=environment, cwd=self.root,
                                capture_output=True, text=True, check=False)
        if result.returncode:
            raise ValueError(f"Bazel {command} failed:\n{result.stderr}")
        if command == "build":
            sys.stderr.write(result.stderr)
        return result.stdout

    @staticmethod
    def provenance_options():
        flags = []
        for key in PROVENANCE_KEYS:
            if key not in os.environ:
                continue
            value = os.environ[key]
            if (any(character in value for character in ("\0", "\n", "\r"))
                    or value.endswith("\\") or "${pwd}" in value):
                raise ValueError(f"{key} must be one env-file line without a trailing backslash or reserved ${{pwd}} marker")
            flags.append(f"--define={key}={value}")
        return flags

    @staticmethod
    def options(target, *, ios="15.0", macos="12.0"):
        flags = ["--config=release",
                 "--@rules_rust//rust/settings:lto=fat",
                 "--@rules_rust//rust/settings:codegen_units=1",
                 "--@rules_rust//rust/settings:extra_exec_rustc_flag=-Cstrip=none",
                 "--@rules_rust//rust/settings:extra_rustc_flag=-Cdebuginfo=0"]
        jobs = os.environ.get("NUXIE_BAZEL_JOBS")
        if jobs and os.environ.get("NUXIE_CI_RUNNER_POLICY_VERSION") != "2":
            if not jobs.isdecimal() or int(jobs) < 1:
                raise ValueError("NUXIE_BAZEL_JOBS must be a positive integer")
            flags.append(f"--jobs={jobs}")
        if "apple" in target:
            flags.extend([
                "--@rules_rust//rust/settings:extra_rustc_flag=-Cstrip=none",
            ])
        return flags + BazelRuntime.platform_options(target, ios=ios, macos=macos)

    @staticmethod
    def platform_options(target, *, ios="15.0", macos="12.0"):
        flags = [f"--platforms=//bazel/platforms:{target}"]
        if target.endswith("linux-android"):
            if target not in ANDROID_TARGETS:
                raise ValueError(f"unsupported Android target: {target}")
            flags.extend(["--extra_toolchains=@androidndk//:all",
                          "--@rules_rust//rust/settings:extra_rustc_flag=-Clink-arg=-Wl,-z,max-page-size=16384",
                          "--@rules_rust//rust/settings:extra_rustc_flag=-Clink-arg=-lc++_shared"])
            ndk = os.environ.get("ANDROID_NDK_HOME") or os.environ.get("ANDROID_NDK_ROOT")
            if not ndk and os.environ.get("ANDROID_HOME"):
                ndk = str(Path(os.environ["ANDROID_HOME"]) / "ndk" / ANDROID_NDK_VERSION)
            if not ndk:
                raise ValueError(f"Android requires NDK {ANDROID_NDK_VERSION} via ANDROID_NDK_HOME")
            ndk = Path(ndk).resolve()
            properties = ndk / "source.properties"
            if not properties.is_file():
                raise ValueError(
                    f"Android requires NDK {ANDROID_NDK_VERSION} with source.properties: {properties}"
                )
            revision = re.search(r"^Pkg\.Revision\s*=\s*(\S+)\s*$", properties.read_text(), re.MULTILINE)
            if revision is None or revision.group(1) != ANDROID_NDK_VERSION:
                raise ValueError(f"Android NDK must be {ANDROID_NDK_VERSION}")
            flags.append(f"--repo_env=ANDROID_NDK_HOME={ndk}")
            prebuilts = list((ndk / "toolchains/llvm/prebuilt").glob("*"))
            if len(prebuilts) != 1:
                raise ValueError("Android NDK must expose exactly one host prebuilt")
            sysroot = prebuilts[0] / "sysroot"
            bindgen = f"--target={target}{ANDROID_API_LEVEL} --sysroot={sysroot} -I{sysroot}/usr/include/{target}"
        else:
            flags.extend([f"--ios_minimum_os={ios}", f"--macos_minimum_os={macos}"])
            xcode = subprocess.check_output(["xcodebuild", "-version"], text=True)
            xcode_version = re.search(r"^Xcode (\S+)$", xcode, re.MULTILINE)
            if xcode_version is None:
                raise ValueError("cannot determine the selected Xcode version")
            flags.append(f"--xcode_version={xcode_version.group(1)}")
            developer = os.environ.get("DEVELOPER_DIR")
            if developer:
                flags.append(f"--repo_env=DEVELOPER_DIR={Path(developer).resolve()}")
            sdk = "macosx" if target.endswith("darwin") else "iphoneos" if target == "aarch64-apple-ios" else "iphonesimulator"
            sdk_root = subprocess.check_output(["xcrun", "--sdk", sdk, "--show-sdk-path"], text=True).strip()
            arch = "arm64" if target.startswith("aarch64") else "x86_64"
            triple = f"{arch}-apple-macos{macos}" if sdk == "macosx" else f"{arch}-apple-ios{ios}" + ("-simulator" if sdk == "iphonesimulator" else "")
            bindgen = f"--target={triple} --sysroot={sdk_root}"
        flags.append(f"--action_env=BINDGEN_EXTRA_CLANG_ARGS={bindgen}")
        return flags

    def toolchain(self, label, target, **versions):
        graph = json.loads(self.run("aquery", f'mnemonic("Rustc", {label})',
                                   *self.options(target, **versions), "--output=jsonproto"))
        actions = graph.get("actions", [])
        if len(actions) != 1:
            raise ValueError(f"shipping target must have one Rustc action: {label}")
        action = actions[0]
        arguments = action["arguments"]
        rustc_argument = arguments[arguments.index("--") + 1]
        match = re.search(r"(?:^|/)external/([^/]+)/rust_toolchain/bin/rustc$", rustc_argument)
        if match is None:
            raise ValueError(f"cannot resolve selected Rust toolchain: {rustc_argument}")
        repository = self.external_root / match[1]
        rustc = repository / "bin/rustc"
        version = subprocess.check_output([rustc, "-vV"], text=True).strip().replace("\n", " ")
        if not version.startswith(f"rustc {RUST_VERSION} "):
            raise ValueError(f"selected Rust compiler must be {RUST_VERSION}: {version}")
        return repository, rustc, version

    def closure(self, label, target, **versions):
        encoded = self.run("cquery", f"deps({label})", *self.options(target, **versions),
                           "--@rules_rust//rust/settings:collect_cfgs",
                           "--output=starlark", "--starlark:file=tools/bazel_runtime_query.bzl")
        crates = [json.loads(line) for line in encoded.splitlines() if line.strip()]
        if not any(crate["label"].endswith(label) for crate in crates):
            raise ValueError(f"configured closure omits shipping root: {label}")
        return crates

    def evidence(self, label, targets, packaging_inputs, **versions):
        files = set(packaging_inputs)
        files.update(path.relative_to(self.root).as_posix() for path in self.root.rglob("BUILD.bazel")
                     if not any(part in ("target", ".git") or part.startswith("bazel-") for part in path.relative_to(self.root).parts))
        files.update(path.relative_to(self.root).as_posix() for path in self.root.rglob("*.bzl")
                     if not any(part in ("target", ".git") or part.startswith("bazel-") for part in path.relative_to(self.root).parts))
        files.update(["Cargo.toml", "Cargo.lock", ".bazelrc", ".bazelversion", "MODULE.bazel", "MODULE.bazel.lock",
                      "bazel/cargo/Cargo.toml", "bazel/cargo/Cargo.lock", "bazel/cargo/Cargo.Bazel.lock",
                      "tools/bazel_runtime_build.py", "tools/bazel_runtime_query.bzl"])
        packages = {}
        libraries = {}
        compiler = None
        rustc_version = None
        tools = {"bazel-launcher": digest(self.executable),
                 "bazel-server": digest(self.installbase / "A-server.jar")}
        workspace = tomllib.loads((self.root / "Cargo.toml").read_text())
        locked = {(item["name"], item["version"]): item for item in
                  tomllib.loads((self.root / "Cargo.lock").read_text()).get("package", [])}
        for target in targets:
            repository, compiler, rustc_version = self.toolchain(label, target, **versions)
            libraries[target] = tree_digest(repository / "lib/rustlib" / target / "lib")
            tools[f"rustc:{target}"] = digest(compiler)
            tools[f"rustc-libraries:{target}"] = tree_digest(repository / "lib")
            for crate in self.closure(label, target, **versions):
                if crate["root"].startswith("external/") and "runtime_crates__" not in crate["root"].split("/")[1]:
                    continue
                for relative in crate["files"]:
                    if not relative.startswith("external/"):
                        files.add(relative)
                source_path = (self.external_root / crate["root"].removeprefix("external/")
                               if crate["root"].startswith("external/")
                               else self.root / crate["root"])
                directory = source_path.parent
                while not (directory / "Cargo.toml").is_file():
                    if directory == directory.parent:
                        raise ValueError(f"crate has no Cargo manifest: {crate['label']}")
                    directory = directory.parent
                manifest = tomllib.loads((directory / "Cargo.toml").read_text())
                package = manifest["package"]
                name = package["name"]
                version = package.get("version", workspace.get("workspace", {}).get("package", {}).get("version"))
                if isinstance(version, dict):
                    version = workspace["workspace"]["package"]["version"]
                external = crate["root"].startswith("external/")
                if not external:
                    files.add(directory.relative_to(self.root).as_posix() + "/Cargo.toml")
                entry = locked.get((name, version)) if external else None
                source = entry.get("source") if entry else None
                if external and source is None:
                    raise ValueError(f"external crate is absent from Cargo.lock: {name} {version}")
                key = (name, version, source or "")
                if key not in packages:
                    packages[key] = {
                        "checksum": entry.get("checksum") if entry else None,
                        "lockEntryHash": hashlib.sha256(canonical(entry)).hexdigest() if entry else None,
                        "manifestPath": None if external else directory.relative_to(self.root).as_posix() + "/Cargo.toml",
                        "name": name, "resolvedSourceHash": tree_digest(directory) if external else None,
                        "source": source, "targets": {}, "version": version,
                    }
                record = packages[key]
                features = [cfg.removeprefix('feature="').removesuffix('"') for cfg in crate["cfgs"] if cfg.startswith('feature="')]
                record["targets"][target] = sorted(set(record["targets"].get(target, [])) | set(features))
        records = []
        for relative in sorted(files):
            path = self.root / relative
            if not path.is_file():
                raise ValueError(f"Bazel distribution input is missing: {relative}")
            records.append({"kind": "bazel-input", "path": relative, "sha256": digest(path)})
        return {"files": records, "packages": [packages[key] for key in sorted(packages)],
                "rustLibraries": libraries, "toolBinaries": tools,
                "rustc": rustc_version, "compiler": str(compiler),
                "bazel": f"bazel {BAZEL_VERSION}", "label": label,
                "platforms": {target: f"//bazel/platforms:{target}" for target in sorted(targets)}}

    def build(self, label, target, output, **versions):
        flags = self.options(target, **versions)
        flags.extend(self.provenance_options())
        attested = _parse_android_provenance(os.environ) if target.endswith("linux-android") else None
        routed = self.pool_build_enabled(target, flags=flags, provenance_env=os.environ)
        if attested is not None and not routed and _local_platform() != attested["platform"]:
            raise ValueError(
                f"Android provenance attests host {attested['host']!r} "
                f"(platform {attested['platform']!r}), which does not match local host "
                f"{_local_platform()!r}, and pool routing cannot guarantee OS-matched placement"
            )
        if routed:
            self.run("build", label, *flags, routed=True)
            files = self.run("cquery", label, *flags, "--output=files", routed=True).strip().splitlines()
        else:
            self.run("build", label, *flags)
            files = self.run("cquery", label, *flags, "--output=files").strip().splitlines()
        extension = ".so" if target.endswith("linux-android") else ".a"
        matches = [
            (Path(item) if Path(item).is_absolute() else self.execroot / item)
            for item in files if item.endswith(extension)
        ]
        if len(matches) != 1:
            raise ValueError(f"shipping target must produce exactly one {extension}: {files}")
        selected = matches[0]
        if routed:
            resolved = selected.resolve()
            allowed_roots = [self.execroot.resolve()]
            root = getattr(self, "root", None)
            homelab_root = (Path(root) / ".nuxie/homelab").resolve() if root is not None else None
            if homelab_root is not None:
                allowed_roots.append(homelab_root)
            if not any(resolved.is_relative_to(allowed) for allowed in allowed_roots):
                raise ValueError(f"pooled artifact path escapes owned workspace outputs: {selected}")
            verify_pooled_host_platform(resolved, homelab_root, os.environ)
        if target.endswith("linux-android") and (
            routed or any(key in os.environ for key in PROVENANCE_KEYS)
        ):
            verify_android_artifact(selected, target, os.environ)
        destination = Path(output)
        destination.parent.mkdir(parents=True, exist_ok=True)
        pending = None
        try:
            with tempfile.NamedTemporaryFile(dir=destination.parent, prefix="." + destination.name + "-", delete=False) as stream:
                pending = Path(stream.name)
                with selected.open("rb") as source:
                    shutil.copyfileobj(source, stream)
                stream.flush()
                os.fsync(stream.fileno())
            os.chmod(pending, 0o644)
            pending.replace(destination)
        finally:
            if pending is not None:
                pending.unlink(missing_ok=True)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("command", choices=("build", "toolchain"))
    parser.add_argument("--repo-root", default=Path(__file__).resolve().parents[1], type=Path)
    parser.add_argument("--label", required=True)
    parser.add_argument("--target", required=True)
    parser.add_argument("--output", type=Path)
    parser.add_argument("--minimum-ios-version", default="15.0")
    parser.add_argument("--minimum-macos-version", default="12.0")
    args = parser.parse_args()
    runtime = BazelRuntime(args.repo_root)
    versions = {"ios": args.minimum_ios_version, "macos": args.minimum_macos_version}
    if args.command == "build":
        if args.output is None:
            parser.error("build requires --output")
        runtime.build(args.label, args.target, args.output, **versions)
    else:
        _, compiler, version = runtime.toolchain(args.label, args.target, **versions)
        host = re.search(r" host: (\S+)", version).group(1)
        objcopy = compiler.parent.parent / "lib/rustlib" / host / "bin/llvm-objcopy"
        if args.output is not None:
            objcopy = retain_packaging_tool(objcopy, args.output.absolute())
        print(json.dumps({"rustc": str(compiler), "version": version, "objcopy": str(objcopy)}))


if __name__ == "__main__":
    try:
        main()
    except (ValueError, OSError, subprocess.CalledProcessError) as error:
        raise SystemExit(f"bazel-runtime-build: {error}") from error
