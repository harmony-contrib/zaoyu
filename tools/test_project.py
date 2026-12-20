"""Reject packages with the wrong application, device scope, or native binary."""

import hashlib
import json
from pathlib import Path
import struct
import tempfile
import unittest
from unittest.mock import patch
import zipfile
import zlib

import project


class PackageVerificationTests(unittest.TestCase):
    def setUp(self):
        self.directory = tempfile.TemporaryDirectory()
        self.addCleanup(self.directory.cleanup)
        self.root = Path(self.directory.name)
        self.addCleanup(patch.stopall)
        patch.object(project, "ROOT", self.root).start()
        (self.root / "config").mkdir()
        self.revision = "a" * 40
        self.app = {"id": "editor", "status": "integrated", "nativeCrate": "editor-ability",
                    "upstreamName": "ExampleCraft", "upstreamCrates": ["example-engine"],
                    "sourceRepository": "https://github.com/harmony-contrib/example.git"}
        (self.root / "config/apps.json").write_text(json.dumps({"apps": [self.app, {
            "id": "launcher", "status": "integrated"}, {"id": "future", "status": "planned"}]}))
        (self.root / "Cargo.toml").write_text(
            '[workspace.dependencies]\nexample-engine = { git = "' + self.app["sourceRepository"]
            + '", rev = "' + self.revision + '" }\n')
        (self.root / "Cargo.lock").write_text("version = 4\n")
        self.runner = project.Project("debug", 2)
        self.library = b"\x7fELF\x02\x01" + bytes(12) + (183).to_bytes(2, "little")
        library_path = self.root / "target/native/debug/arm64-v8a/libeditor_ability.so"
        library_path.parent.mkdir(parents=True)
        library_path.write_bytes(self.library)
        library_path.with_suffix(".json").write_text(json.dumps({
            **self.runner.native_provenance("editor"), "sha256": hashlib.sha256(self.library).hexdigest()}))

    def package(self, *, product="editor", devices=None, libraries=None, bundle=None,
                launcher_action="ohos.want.action.home", licenses=True):
        hap = self.root / "test.hap"
        manifest = {"app": {"bundleName": bundle or "com.richerfu." + product},
                    "module": {"name": product, "deviceTypes": devices or ["tablet", "2in1"],
                               "abilities": [{"name": "EntryAbility", "exported": True,
                                              "skills": [{"actions": [launcher_action]}]}]}}
        if libraries is None:
            libraries = {"libs/arm64-v8a/libeditor_ability.so": self.library}
        with zipfile.ZipFile(hap, "w") as archive:
            archive.writestr("module.json", json.dumps(manifest))
            if licenses:
                for name in ("LICENSE-MIT", "LICENSE-APACHE", "NOTICE", "upstream/LICENSE-MIT"):
                    archive.writestr("resources/rawfile/zaoyu-licenses/" + name, "License fixture")
            for name, data in libraries.items():
                archive.writestr(name, data)
        return hap

    def test_verified_package_records_its_own_source(self):
        report = self.runner.verify("editor", self.package())
        self.assertEqual(report["sourceRevision"], self.revision)
        self.assertEqual(report["sourceRepository"], self.app["sourceRepository"])
        self.assertEqual(self.runner.products, ("editor", "launcher"))

    def test_rejects_wrong_bundle(self):
        with self.assertRaisesRegex(RuntimeError, "identity mismatch"):
            self.runner.verify("editor", self.package(bundle="com.richerfu.other"))

    def test_rejects_phone_support(self):
        with self.assertRaisesRegex(RuntimeError, "device scope"):
            self.runner.verify("editor", self.package(devices=["phone", "tablet", "2in1"]))

    def test_rejects_missing_desktop_launcher(self):
        with self.assertRaisesRegex(RuntimeError, "desktop launcher"):
            self.runner.verify("editor", self.package(launcher_action="action.system.home"))

    def test_rejects_missing_licenses(self):
        with self.assertRaisesRegex(RuntimeError, "license notice"):
            self.runner.verify("editor", self.package(licenses=False))

    def test_rejects_another_editors_native_library(self):
        libraries = {"libs/arm64-v8a/libeditor_ability.so": self.library,
                     "libs/arm64-v8a/libother_ability.so": self.library}
        with self.assertRaisesRegex(RuntimeError, "Unexpected native editor"):
            self.runner.verify("editor", self.package(libraries=libraries))

    def test_rejects_stale_native_build(self):
        with self.assertRaisesRegex(RuntimeError, "differs from the current build"):
            self.runner.verify("editor", self.package(libraries={
                "libs/arm64-v8a/libeditor_ability.so": self.library + b"stale"}))

    def test_launcher_has_no_editor_source_or_library(self):
        report = self.runner.verify("launcher", self.package(product="launcher", libraries={}))
        self.assertNotIn("sourceRepository", report)
        self.assertIsNone(report["nativeLibrarySha256"])
        with self.assertRaisesRegex(RuntimeError, "unexpectedly contains"):
            self.runner.verify("launcher", self.package(product="launcher"))

    def test_rejects_relabeling_an_old_binary_after_dependency_change(self):
        manifest = self.root / "Cargo.toml"
        manifest.write_text(manifest.read_text().replace(self.revision, "b" * 40))
        changed_project = project.Project("debug", 2)
        with self.assertRaisesRegex(RuntimeError, "provenance is stale"):
            changed_project.verify("editor", self.package())

    def test_rejects_changed_rust_sources_and_features(self):
        source = self.root / "crates/editor-ability/src/host.rs"
        source.parent.mkdir(parents=True)
        source.write_text("// New host implementation\n")
        with self.assertRaisesRegex(RuntimeError, "provenance is stale"):
            self.runner.verify("editor", self.package())
        source.unlink()
        feature_project = project.Project("debug", 2, "ohos-control")
        with self.assertRaisesRegex(RuntimeError, "provenance is stale"):
            feature_project.verify("editor", self.package())

    def test_rejects_unpinned_dependency(self):
        manifest = self.root / "Cargo.toml"
        manifest.write_text(manifest.read_text().replace(self.revision, "main"))
        with self.assertRaisesRegex(RuntimeError, "full commit revision"):
            project.Project("debug", 2)

    def test_rejects_another_products_crate_mapping(self):
        catalog = self.root / "config/apps.json"
        catalog.write_text(catalog.read_text().replace("editor-ability", "another-ability"))
        with self.assertRaisesRegex(RuntimeError, "own native crate"):
            project.Project("debug", 2)

    def test_rejects_changed_cargo_configuration(self):
        config = self.root / ".cargo/config.toml"
        config.parent.mkdir()
        config.write_text('[build]\nrustflags = ["-C", "opt-level=1"]\n')
        with self.assertRaisesRegex(RuntimeError, "provenance is stale"):
            self.runner.verify("editor", self.package())

    def test_rejects_changed_compiler_flags(self):
        for key, value in {"RUSTFLAGS": "-C opt-level=1", "RUSTUP_TOOLCHAIN": "different-toolchain",
                           "OHOS_NDK_HOME": "/different-sdk"}.items():
            with self.subTest(key=key), patch.dict("os.environ", {key: value}):
                changed = project.Project("debug", 2)
                with self.assertRaisesRegex(RuntimeError, "provenance is stale"):
                    changed.verify("editor", self.package())

    def test_fingerprints_external_font_contents(self):
        fonts = self.root / "test-fonts"
        fonts.mkdir()
        font = fonts / "fixture.ttf"
        font.write_bytes(b"first fixture font")
        self.runner.env["CRAFT_FONTS_DIR"] = str(fonts)
        original = self.runner.native_provenance("editor")
        font.write_bytes(b"changed fixture font")
        self.assertNotEqual(original, self.runner.native_provenance("editor"))
        with self.assertRaisesRegex(RuntimeError, "provenance is stale"):
            self.runner.verify("editor", self.package())

    def test_batch_build_keeps_each_native_library_separate(self):
        catalog = self.root / "config/apps.json"
        data = json.loads(catalog.read_text())
        data["apps"].append({**self.app, "id": "second", "nativeCrate": "second-ability"})
        catalog.write_text(json.dumps(data))
        runner = project.Project("debug", 2)
        build_target = self.root / "cargo-target"
        native_target = build_target / project.TARGET / "debug"
        native_target.mkdir(parents=True)
        for product in ("editor", "second"):
            (native_target / f"lib{product}_ability.so").write_bytes(self.library + product.encode())

        def run(args, **kwargs):
            if args[:2] == ["cargo", "metadata"]:
                return json.dumps({"target_directory": str(build_target)})
            return ""

        with patch.object(runner, "native_environment"), patch.object(runner, "sdk", return_value=self.root / "sdk"), \
                patch.object(runner, "run", side_effect=run) as command:
            staged = runner.rust_products(["editor", "second"])
        builds = [call.args[0] for call in command.call_args_list if call.args[0][:2] == ["cargo", "build"]]
        self.assertEqual(len(builds), 1)
        self.assertIn("editor-ability", builds[0])
        self.assertIn("second-ability", builds[0])
        for product, path in staged.items():
            self.assertEqual(path, self.root / "entries" / product / f"libs/arm64-v8a/lib{product}_ability.so")
            self.assertEqual(path.read_bytes(), self.library + product.encode())
            report = self.root / f"target/native/debug/arm64-v8a/lib{product}_ability.json"
            self.assertEqual(json.loads(report.read_text())["sha256"], hashlib.sha256(path.read_bytes()).hexdigest())

    def test_catalog_generates_dynamic_suite_meta_and_counts(self):
        (self.root / "Cargo.toml").write_text(
            '[workspace.package]\nversion = "0.22.0"\n'
            '[workspace.dependencies]\nexample-engine = { git = "' + self.app["sourceRepository"]
            + '", rev = "' + self.revision + '" }\n')
        apps_data = {
            "apps": [
                {
                    **self.app,
                    "english": "Editor",
                    "chinese": "造隅编辑",
                    "bundleName": "com.richerfu.editor",
                    "tagline": "Custom tagline",
                    "blurb": "Custom blurb",
                },
                {
                    "id": "nodune",
                    "english": "Nodune",
                    "chinese": "造隅工坊",
                    "bundleName": "com.richerfu.nodune",
                    "status": "integrated",
                },
                {
                    "id": "future",
                    "english": "Future",
                    "chinese": "造隅未来",
                    "bundleName": "com.richerfu.future",
                    "status": "planned",
                },
            ]
        }
        (self.root / "config/apps.json").write_text(json.dumps(apps_data))
        suite = self.root / "branding/app-suite"
        suite.mkdir(parents=True)
        (suite / "redesign-spec.json").write_text(json.dumps({
            "apps": [
                {"product": "editor", "bg": "#0C7E86", "symbol": "凤凰", "rationale": "Fallback blurb"},
                {"product": "nodune", "bg": "#244D4A", "symbol": "白泽"},
            ]
        }))
        (suite / "names.json").write_text(json.dumps({
            "apps": [
                {"product_slug": "editor", "category": "影像", "purpose": "图像编辑"},
                {"product_slug": "future", "category": "影音", "purpose": "音频创作", "bg": "#3E6479", "symbol": "夔"},
            ]
        }))
        media = self.root / "AppScope/resources/base/media"
        media.mkdir(parents=True)
        (media / "editor_icon.png").write_bytes(b"png")

        runner = project.Project("debug", 2)
        runner.catalog()

        generated = (self.root / "entries/nodune/src/main/ets/catalog.ets").read_text()
        self.assertIn('export const SUITE_VERSION: string = "v0.22.0";', generated)
        self.assertIn("export const EDITOR_COUNT: number = 1;", generated)
        self.assertIn('export const SUITE_CATEGORIES: string[] = ["影像", "影音"];', generated)
        self.assertIn('symbol: "凤凰"', generated)
        self.assertIn('color: "#0C7E86"', generated)
        self.assertIn("icon: $r('app.media.editor_icon')", generated)
        self.assertIn('tagline: "Custom tagline"', generated)
        self.assertIn('blurb: "Custom blurb"', generated)
        # Missing media icon falls back to app_icon without breaking ArkTS resource compilation.
        self.assertIn("icon: $r('app.media.app_icon')", generated)

    @staticmethod
    def _build_elf_with_needed(needed: tuple[str, ...]) -> bytes:
        strtab = bytearray(b"\x00")
        dyn = bytearray()
        for name in needed:
            offset = len(strtab)
            strtab.extend(name.encode("utf-8") + b"\x00")
            dyn.extend(struct.pack("<qQ", 1, offset))  # DT_NEEDED
        dyn.extend(struct.pack("<qQ", 0, 0))  # DT_NULL

        # Layout: 64-byte Elf64_Ehdr | strtab | dyn | 3 x 64-byte Elf64_Shdr
        ehdr_size = 64
        strtab_off = ehdr_size
        dyn_off = strtab_off + len(strtab)
        shoff = dyn_off + len(dyn)

        ehdr = bytearray(ehdr_size)
        ehdr[0:6] = b"\x7fELF\x02\x01"
        struct.pack_into("<H", ehdr, 18, 183)  # EM_AARCH64
        struct.pack_into("<Q", ehdr, 40, shoff)  # e_shoff
        struct.pack_into("<HH", ehdr, 58, 64, 3)  # e_shentsize, e_shnum

        shdr_null = struct.pack("<IIQQQQIIQQ", 0, 0, 0, 0, 0, 0, 0, 0, 0, 0)
        shdr_strtab = struct.pack("<IIQQQQIIQQ", 0, 3, 0, 0, strtab_off, len(strtab), 0, 0, 1, 0)
        shdr_dyn = struct.pack("<IIQQQQIIQQ", 0, 6, 0, 0, dyn_off, len(dyn), 1, 0, 8, 16)
        return bytes(ehdr) + bytes(strtab) + bytes(dyn) + shdr_null + shdr_strtab + shdr_dyn

    def test_elf_needed_and_rejects_unbundled_libcxx_shared(self):
        clean_elf = self._build_elf_with_needed(("libace_napi.z.so", "libc.so"))
        self.assertEqual(project.Project.elf_needed_libraries(clean_elf), ("libace_napi.z.so", "libc.so"))

        lib_path = self.root / "target/native/debug/arm64-v8a/libeditor_ability.so"
        lib_path.write_bytes(clean_elf)
        lib_path.with_suffix(".json").write_text(json.dumps({
            **self.runner.native_provenance("editor"), "sha256": hashlib.sha256(clean_elf).hexdigest()}))
        self.runner.verify("editor", self.package(libraries={"libs/arm64-v8a/libeditor_ability.so": clean_elf}))

        cxx_elf = self._build_elf_with_needed(("libace_napi.z.so", "libc++_shared.so", "libc.so"))
        self.assertEqual(
            project.Project.elf_needed_libraries(cxx_elf),
            ("libace_napi.z.so", "libc++_shared.so", "libc.so"),
        )
        lib_path.write_bytes(cxx_elf)
        lib_path.with_suffix(".json").write_text(json.dumps({
            **self.runner.native_provenance("editor"), "sha256": hashlib.sha256(cxx_elf).hexdigest()}))
        with self.assertRaisesRegex(RuntimeError, r"requires libc\+\+_shared\.so"):
            self.runner.verify("editor", self.package(libraries={"libs/arm64-v8a/libeditor_ability.so": cxx_elf}))
        # Packaging libc++_shared.so alongside the native library satisfies the check.
        self.runner.verify("editor", self.package(libraries={
            "libs/arm64-v8a/libeditor_ability.so": cxx_elf,
            "libs/arm64-v8a/libc++_shared.so": clean_elf,
        }))

    def test_native_environment_and_provenance_track_cxxstdlib(self):
        sdk = self.root / "sdk"
        (sdk / "native/llvm/bin").mkdir(parents=True)
        (sdk / "native/llvm/bin/clang").write_text("")
        with patch.object(self.runner, "sdk", return_value=sdk):
            self.runner.native_environment()
        self.assertEqual(self.runner.env["CXXSTDLIB_aarch64_unknown_linux_ohos"], "")
        with patch.dict("os.environ", {"CXXSTDLIB_aarch64_unknown_linux_ohos": "c++_static"}):
            changed = project.Project("debug", 2)
            with self.assertRaisesRegex(RuntimeError, "provenance is stale"):
                changed.verify("editor", self.package())

    def test_release_nolto_uses_separate_profile_and_target_dir(self):
        catalog = self.root / "config/apps.json"
        data = json.loads(catalog.read_text())
        data["apps"].append({**self.app, "id": "nolto", "nativeCrate": "nolto-ability", "releaseNoLto": True})
        catalog.write_text(json.dumps(data))
        runner = project.Project("release", 2)
        self.assertEqual(runner.rust_profile("editor"), "release")
        self.assertEqual(runner.rust_profile("nolto"), "release-nolto")
        self.assertEqual(project.Project("debug", 2).rust_profile("nolto"), "debug")

        build_target = self.root / "cargo-target"
        (build_target / project.TARGET / "release").mkdir(parents=True)
        (build_target / project.TARGET / "release-nolto").mkdir(parents=True)
        (build_target / project.TARGET / "release/libeditor_ability.so").write_bytes(self.library + b"lto")
        (build_target / project.TARGET / "release-nolto/libnolto_ability.so").write_bytes(self.library + b"nolto")

        def run(args, **kwargs):
            if args[:2] == ["cargo", "metadata"]:
                return json.dumps({"target_directory": str(build_target)})
            return ""

        with patch.object(runner, "native_environment"), patch.object(runner, "sdk", return_value=self.root / "sdk"), \
                patch.object(runner, "run", side_effect=run) as command:
            staged = runner.rust_products(["editor", "nolto"])
        builds = [call.args[0] for call in command.call_args_list if call.args[0][:2] == ["cargo", "build"]]
        self.assertEqual(len(builds), 2)
        self.assertIn("--release", builds[0])
        self.assertIn("editor-ability", builds[0])
        self.assertNotIn("nolto-ability", builds[0])
        self.assertIn("--profile", builds[1])
        self.assertIn("release-nolto", builds[1])
        self.assertIn("nolto-ability", builds[1])
        self.assertEqual(staged["editor"].read_bytes(), self.library + b"lto")
        self.assertEqual(staged["nolto"].read_bytes(), self.library + b"nolto")

        # Toggling releaseNoLto invalidates native provenance.
        before = runner.native_provenance("nolto")
        data["apps"][-1]["releaseNoLto"] = False
        catalog.write_text(json.dumps(data))
        self.assertNotEqual(before, project.Project("release", 2).native_provenance("nolto"))

    def test_native_provenance_tracks_start_window_icon(self):
        icon = self.root / "entries/editor/src/main/resources/base/media/start_window_icon.png"
        icon.parent.mkdir(parents=True, exist_ok=True)
        icon.write_bytes(b"splash-v1")
        before = self.runner.native_provenance("editor")
        icon.write_bytes(b"splash-v2")
        self.assertNotEqual(before, self.runner.native_provenance("editor"))

    def test_native_provenance_ignores_ability_host_arkts_edits(self):
        host = self.root / "packages/ability-host/src/main/ets/EditorHostSurface.ets"
        host.parent.mkdir(parents=True, exist_ok=True)
        host.write_text("// v1\n")
        before = self.runner.native_provenance("editor")
        host.write_text("// v2\n")
        self.assertEqual(before, self.runner.native_provenance("editor"))


class AbilityHostAppBarIconTests(unittest.TestCase):
    """Ensure shared editor host prepares the pure-motif icon and lets ArkUI commit AppBar before XComponent."""

    def test_editor_ability_prepares_window_icon_in_parallel_and_signals_ready(self):
        repo = Path(__file__).resolve().parents[1]
        ability_src = (repo / "packages/ability-host/src/main/ets/EditorAbility.ets").read_text()
        icon_src = (repo / "packages/ability-host/src/main/ets/EditorWindowIcon.ets").read_text()
        surface_src = (repo / "packages/ability-host/src/main/ets/EditorHostSurface.ets").read_text()

        prepare_idx = ability_src.index("prepareInitialWindowIcon(this.context)")
        load_idx = ability_src.index("windowStage.loadContent('pages/Index')")
        apply_idx = ability_src.index("applyPreparedWindowIcon(this.context, preparedIcon)")
        self.assertLess(prepare_idx, load_idx, "window_icon decode must start before loadContent")
        self.assertLess(load_idx, apply_idx, "setMissionWindowIcon must run after loadContent resolves")
        self.assertIn("finally {", ability_src)
        self.assertIn("EDITOR_WINDOW_ICON_READY_KEY", ability_src)
        self.assertIn("releasePreparedWindowIcon(preparedIcon)", ability_src)

        self.assertIn("pixelMap.release()", icon_src)
        self.assertIn("source.release()", icon_src)
        self.assertIn("deviceInfo.sdkApiVersion >= 22", icon_src)

        self.assertIn("if (this.surfaceMounted && this.moduleName !== '')", surface_src)
        self.assertIn("aboutToDisappear(): void", surface_src)
        self.assertIn("clearMountTimers()", surface_src)
        self.assertIn("ICON_READY_TIMEOUT_MS", surface_src)
        self.assertIn("SURFACE_MOUNT_FALLBACK_MS", surface_src)

    def test_editor_ability_manages_manual_starting_window_removal(self):
        repo = Path(__file__).resolve().parents[1]
        ability_src = (repo / "packages/ability-host/src/main/ets/EditorAbility.ets").read_text()
        starting_src = (repo / "packages/ability-host/src/main/ets/EditorStartingWindow.ets").read_text()
        shadrune_ability = (repo / "entries/shadrune/src/main/ets/entryability/EntryAbility.ets").read_text()

        register_idx = ability_src.index("StartingWindowGate.register(windowStage)")
        load_idx = ability_src.index("windowStage.loadContent('pages/Index')")
        self.assertLess(register_idx, load_idx, "starting window gate must arm before loadContent")
        self.assertIn("StartingWindowGate.unregister(this.activeWindowStage)", ability_src)
        self.assertIn("override onDestroy(): Promise<void>", ability_src)
        self.assertIn("StartingWindowGate.remove(windowStage, 'load-content-error')", ability_src)
        self.assertIn("StartingWindowGate.onWindowAction(", ability_src)
        invoke_idx = ability_src.index("return await super.invokeAsync(action, payload, context);")
        finally_idx = ability_src.index("} finally {", invoke_idx)
        action_idx = ability_src.index("StartingWindowGate.onWindowAction(", finally_idx)
        self.assertLess(finally_idx, action_idx, "starting window hook must run in finally for tablet + 2in1 safety")

        self.assertIn("deviceInfo.sdkApiVersion < 14", starting_src)
        self.assertIn("windowStage.removeStartingWindow()", starting_src)
        self.assertIn("clearTimeout(tracker.fallbackTimer)", starting_src)
        self.assertIn("STARTING_WINDOW_FALLBACK_MS", starting_src)
        self.assertIn("waitForWorkbenchTitle: true", shadrune_ability)


class SuiteBrandingAssetsTests(unittest.TestCase):
    """Verify all 22 integrated entries follow the $media:app_icon, transparent window icon, and splash spec."""

    @staticmethod
    def _read_png_header(path: Path) -> tuple[int, int, int]:
        """Return (width, height, color_type) from a PNG IHDR chunk."""
        data = path.read_bytes()
        if data[:8] != b"\x89PNG\r\n\x1a\n" or data[12:16] != b"IHDR":
            raise AssertionError(f"{path} is not a valid PNG file")
        width, height, bit_depth, color_type, comp, filt, interlace = struct.unpack_from(">IIBBBBB", data, 16)
        if bit_depth != 8 or comp != 0 or filt != 0 or interlace != 0:
            raise AssertionError(f"Unsupported PNG format in {path}: depth={bit_depth} interlace={interlace}")
        return width, height, color_type

    @staticmethod
    def _decode_png_alpha(path: Path) -> tuple[int, int, int, bytes | None]:
        """Decode alpha channel bytes for an 8-bit PNG (None when RGB without alpha)."""
        data = path.read_bytes()
        if data[:8] != b"\x89PNG\r\n\x1a\n":
            raise AssertionError(f"{path} is not a valid PNG file")
        pos = 8
        width = height = color_type = 0
        idat = bytearray()
        while pos + 8 <= len(data):
            length, ctype = struct.unpack_from(">I4s", data, pos)
            pos += 8
            chunk = data[pos:pos + length]
            pos += length + 4
            if ctype == b"IHDR":
                width, height, bit_depth, color_type, comp, filt, interlace = struct.unpack(">IIBBBBB", chunk)
                if bit_depth != 8 or comp != 0 or filt != 0 or interlace != 0:
                    raise AssertionError(f"Unsupported PNG format in {path}: depth={bit_depth} interlace={interlace}")
            elif ctype == b"IDAT":
                idat.extend(chunk)
            elif ctype == b"IEND":
                break
        if color_type == 2:
            return width, height, color_type, None
        if color_type != 6:
            raise AssertionError(f"Unexpected PNG color_type={color_type} in {path}")
        raw = zlib.decompress(bytes(idat))
        bpp = 4
        stride = width * bpp
        out = bytearray(height * stride)
        for y in range(height):
            src_off = y * (stride + 1)
            ftype = raw[src_off]
            row = raw[src_off + 1:src_off + 1 + stride]
            dst_off = y * stride
            prev_off = (y - 1) * stride
            if ftype == 0:
                out[dst_off:dst_off + stride] = row
            elif ftype == 1:
                for i in range(stride):
                    a = out[dst_off + i - bpp] if i >= bpp else 0
                    out[dst_off + i] = (row[i] + a) & 0xFF
            elif ftype == 2:
                for i in range(stride):
                    b = out[prev_off + i] if y > 0 else 0
                    out[dst_off + i] = (row[i] + b) & 0xFF
            elif ftype == 3:
                for i in range(stride):
                    a = out[dst_off + i - bpp] if i >= bpp else 0
                    b = out[prev_off + i] if y > 0 else 0
                    out[dst_off + i] = (row[i] + ((a + b) >> 1)) & 0xFF
            elif ftype == 4:
                for i in range(stride):
                    a = out[dst_off + i - bpp] if i >= bpp else 0
                    b = out[prev_off + i] if y > 0 else 0
                    c = out[prev_off + i - bpp] if (y > 0 and i >= bpp) else 0
                    p = a + b - c
                    pa, pb, pc = abs(p - a), abs(p - b), abs(p - c)
                    pr = a if (pa <= pb and pa <= pc) else (b if pb <= pc else c)
                    out[dst_off + i] = (row[i] + pr) & 0xFF
            else:
                raise AssertionError(f"Unknown PNG filter {ftype} in {path}")
        return width, height, color_type, bytes(out[3::4])

    def test_entries_align_icon_spec_and_full_color_launch_screen(self):
        repo = Path(__file__).resolve().parents[1]
        catalog = json.loads((repo / "config/apps.json").read_text())["apps"]
        spec = {a["product"]: a for a in json.loads((repo / "branding/app-suite/redesign-spec.json").read_text())["apps"]}
        names = {a["product_slug"]: a for a in json.loads((repo / "branding/app-suite/names.json").read_text())["apps"]}
        self.assertEqual(set(spec), {a["id"] for a in catalog})
        self.assertEqual(set(names), set(spec))

        obsolete_media = (
            "layered_image.json",
            "icon_bg.png",
            "icon_fg.png",
            "start_window_bg.png",
            "start_window_brand.png",
        )
        for app in catalog:
            pid = app["id"]
            design = spec[pid]
            self.assertEqual(names[pid]["framing"], design["framing"], f"names.json framing out of sync for {pid}")

            entry_main = repo / app["entry"] / "src/main"
            module = json.loads((entry_main / "module.json5").read_text())
            ability = module["module"]["abilities"][0]
            self.assertEqual(ability["icon"], "$media:app_icon", pid)
            self.assertEqual(ability["startWindow"], "$profile:start_window", pid)
            self.assertEqual(ability["startWindowIcon"], "$media:start_window_icon", pid)
            self.assertEqual(ability["startWindowBackground"], "$color:start_window_background", pid)
            metadata = {item["name"]: item.get("value") for item in ability.get("metadata", [])}
            if app.get("nativeCrate"):
                self.assertEqual(
                    metadata.get("enable.remove.starting.window"),
                    "true",
                    f"{pid} must enable manual starting-window removal",
                )
            else:
                self.assertNotIn("enable.remove.starting.window", metadata, pid)

            base_res = entry_main / "resources/base"
            color_json = json.loads((base_res / "element/color.json").read_text())
            colors = {item["name"]: item["value"] for item in color_json["color"]}
            self.assertEqual(colors.get("start_window_background"), design["bg"], pid)

            sw_json = json.loads((base_res / "profile/start_window.json").read_text())
            self.assertEqual(sw_json["startWindowBackgroundColor"], "$color:start_window_background", pid)
            self.assertEqual(sw_json["startWindowIllustration"], "$media:start_window_icon", pid)
            self.assertEqual(sw_json["startWindowType"], "REQUIRED_SHOW", pid)
            self.assertEqual(sw_json["startWindowColorModeType"], "FOLLOW_APPLICATION", pid)
            for forbidden in ("startWindowBrandingImage", "startWindowBackgroundImage", "startWindowBackgroundImageFit", "startWindowAppIcon"):
                self.assertNotIn(forbidden, sw_json, f"{pid} start_window.json must not set {forbidden}")

            media_dir = base_res / "media"
            app_icon = media_dir / "app_icon.png"
            scope_icon = repo / f"AppScope/resources/base/media/{pid}_icon.png"
            start_icon = media_dir / "start_window_icon.png"
            window_icon = media_dir / "window_icon.png"
            self.assertTrue(app_icon.is_file(), pid)
            self.assertTrue(scope_icon.is_file(), pid)
            self.assertTrue(start_icon.is_file(), pid)
            self.assertTrue(window_icon.is_file(), pid)
            self.assertEqual(app_icon.read_bytes(), scope_icon.read_bytes(), pid)

            # Desktop app_icon stays opaque 512x512 per Edition-08 spec.
            aw, ah, act = self._read_png_header(app_icon)
            self.assertEqual((aw, ah), (512, 512), pid)
            if act == 6:
                _, _, _, app_alpha = self._decode_png_alpha(app_icon)
                self.assertEqual(min(app_alpha), 255, f"{pid} app_icon.png must stay opaque")
            else:
                self.assertEqual(act, 2, f"{pid} app_icon.png must be opaque RGB")

            # Launch screen start_window_icon stays 640x640 RGBA.
            self.assertEqual(self._read_png_header(start_icon), (640, 640, 6), pid)

            # Runtime window/Dock icon must be 128x128 transparent RGBA with non-empty opaque motif.
            ww, wh, wct, w_alpha = self._decode_png_alpha(window_icon)
            self.assertEqual((ww, wh, wct), (128, 128, 6), pid)
            self.assertIsNotNone(w_alpha, pid)
            self.assertEqual(min(w_alpha), 0, f"{pid} window_icon.png must have transparent background")
            self.assertEqual(max(w_alpha), 255, f"{pid} window_icon.png must have opaque motif")
            corners = (w_alpha[0], w_alpha[ww - 1], w_alpha[(wh - 1) * ww], w_alpha[wh * ww - 1])
            self.assertEqual(corners, (0, 0, 0, 0), f"{pid} window_icon.png corners must be transparent")
            opaque_count = sum(1 for a in w_alpha if a >= 200)
            transparent_count = sum(1 for a in w_alpha if a == 0)
            self.assertGreater(opaque_count, 2000, f"{pid} window_icon.png motif too sparse")
            self.assertGreater(transparent_count, 2000, f"{pid} window_icon.png background not transparent")

            if app.get("nativeCrate"):
                branding_icon = repo / f"branding/{pid}-128.png"
                self.assertTrue(branding_icon.is_file(), pid)
                self.assertEqual(
                    branding_icon.read_bytes(),
                    window_icon.read_bytes(),
                    f"{pid} branding/{pid}-128.png must match transparent window_icon.png",
                )

            for removed in obsolete_media:
                self.assertFalse((media_dir / removed).exists(), f"{pid} still has obsolete media file {removed}")


if __name__ == "__main__":
    unittest.main()
