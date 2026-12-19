"""Reject packages with the wrong application, device scope, or native binary."""

import hashlib
import json
from pathlib import Path
import struct
import tempfile
import unittest
from unittest.mock import patch
import zipfile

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


class SuiteBrandingAssetsTests(unittest.TestCase):
    """Verify all 22 integrated entries follow the $media:app_icon and full-bleed splash spec."""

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
            self.assertTrue((media_dir / "app_icon.png").is_file(), pid)
            self.assertTrue((media_dir / "start_window_icon.png").is_file(), pid)
            for removed in obsolete_media:
                self.assertFalse((media_dir / removed).exists(), f"{pid} still has obsolete media file {removed}")


if __name__ == "__main__":
    unittest.main()
