#!/usr/bin/env python3
"""Validate generated native target, capability, deployment, and resource mappings."""

import json
import plistlib
import subprocess
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
BACKUP_KEYCHAIN_GROUP = "$(AppIdentifierPrefix)org.hardpause.screen-time-backup"
ENTITLED_TARGETS = {
    "HardPause": "App/HardPauseApp.entitlements",
    "HardPauseBrowserWorker": "App/HardPause.entitlements",
}
MACOS_PRODUCTS = {
    "HardPause": ("com.apple.product-type.application", "HardPause.app"),
    "HardPauseBrowserWorker": (
        "com.apple.product-type.application",
        "HardPauseBrowserWorker.app",
    ),
    "HardPauseService": ("com.apple.product-type.tool", "hard-pause-service"),
    "HardPauseCLI": ("com.apple.product-type.tool", "hard-pause"),
    "HardPauseTests": ("com.apple.product-type.bundle.unit-test", "HardPauseTests.xctest"),
    "HardPauseServiceTests": (
        "com.apple.product-type.bundle.unit-test",
        "HardPauseServiceTests.xctest",
    ),
}
MACOS_BUNDLED_SERVICE_FILES = {
    "$(TARGET_BUILD_DIR)/$(UNLOCALIZED_RESOURCES_FOLDER_PATH)/install-macos-service.sh",
    "$(TARGET_BUILD_DIR)/$(UNLOCALIZED_RESOURCES_FOLDER_PATH)/uninstall-macos-service.sh",
    "$(TARGET_BUILD_DIR)/$(UNLOCALIZED_RESOURCES_FOLDER_PATH)/service-dry-run.sh",
    "$(TARGET_BUILD_DIR)/$(UNLOCALIZED_RESOURCES_FOLDER_PATH)/org.hardpause.service.plist",
    "$(TARGET_BUILD_DIR)/$(UNLOCALIZED_RESOURCES_FOLDER_PATH)/hard-pause-service",
    "$(TARGET_BUILD_DIR)/$(UNLOCALIZED_RESOURCES_FOLDER_PATH)/hard-pause",
    "$(TARGET_BUILD_DIR)/$(UNLOCALIZED_RESOURCES_FOLDER_PATH)/HardPauseBrowserWorker.app",
}


def require(condition, message):
    if not condition:
        raise ValueError(message)


def native_targets(objects):
    return {
        item["name"]: item
        for item in objects.values()
        if item.get("isa") == "PBXNativeTarget"
    }


def validate_target_mappings(objects, expected):
    targets = native_targets(objects)
    for name, path in expected.items():
        require(name in targets, f"{name}: target is missing")
        configs = objects[targets[name]["buildConfigurationList"]]["buildConfigurations"]
        require(configs, f"{name}: no build configurations")
        for config_id in configs:
            config = objects[config_id]
            actual = config["buildSettings"].get("CODE_SIGN_ENTITLEMENTS")
            require(actual == path, f'{name}/{config["name"]}: expected {path}, found {actual}')


def resource_paths(objects, target_name="HardPause"):
    target = native_targets(objects)[target_name]
    resources = [
        objects[phase]
        for phase in target.get("buildPhases", [])
        if objects[phase].get("isa") == "PBXResourcesBuildPhase"
    ]
    return {
        objects[objects[item]["fileRef"]].get("path")
        for phase in resources
        for item in phase.get("files", [])
        if "fileRef" in objects[item]
    }


def validate_mascot_resources(objects):
    paths = resource_paths(objects)
    require("../web/mascot" in paths, "HardPause: shared mascot folder is not a resource")
    require(
        bool({"../web/mascot/first-frame.svg", "first-frame.svg"} & paths),
        "HardPause: first-frame SVG is not a root bundle resource",
    )


def validate_macos_products(objects):
    targets = native_targets(objects)
    require("HardPauseFilter" not in targets, "HardPauseFilter: retired target must not be generated")
    for name, (product_type, product_path) in MACOS_PRODUCTS.items():
        require(name in targets, f"{name}: production target is missing")
        target = targets[name]
        require(target.get("productType") == product_type, f"{name}: wrong product type")
        reference = objects.get(target.get("productReference"), {})
        require(reference.get("path") == product_path, f"{name}: wrong product name")


def validate_macos_service_packaging(objects):
    app = native_targets(objects)["HardPause"]
    scripts = [
        objects[phase]
        for phase in app.get("buildPhases", [])
        if objects[phase].get("isa") == "PBXShellScriptBuildPhase"
        and objects[phase].get("name") == "Bundle production service"
    ]
    require(len(scripts) == 1, "HardPause: production service bundle phase is missing")
    outputs = set(scripts[0].get("outputPaths", []))
    require(
        outputs == MACOS_BUNDLED_SERVICE_FILES,
        "HardPause: bundled service outputs are incomplete or unexpected",
    )


def validate_deployment(objects, minimum):
    targets = native_targets(objects)
    key = "MACOSX_DEPLOYMENT_TARGET"
    expected_sdk = "macosx"
    project = next(item for item in objects.values() if item.get("isa") == "PBXProject")
    project_configs = {
        objects[config_id]["name"]: objects[config_id]["buildSettings"]
        for config_id in objects[project["buildConfigurationList"]]["buildConfigurations"]
    }
    for name, target in targets.items():
        configs = objects[target["buildConfigurationList"]]["buildConfigurations"]
        for config_id in configs:
            config = objects[config_id]
            inherited = project_configs.get(config["name"], {})
            deployment = config["buildSettings"].get(key, inherited.get(key))
            sdk = config["buildSettings"].get("SDKROOT", inherited.get("SDKROOT"))
            require(
                deployment == minimum,
                f'{name}/{config["name"]}: expected {key}={minimum}',
            )
            require(
                sdk == expected_sdk,
                f'{name}/{config["name"]}: expected SDKROOT={expected_sdk}',
            )


def validate_macos_entitlements(settings):
    require(
        "com.apple.security.app-sandbox" not in settings,
        "Mac targets must remain unsandboxed for system integration",
    )
    require(
        settings.get("com.apple.security.network.client") is True,
        "Mac targets need network client access for website list updates",
    )
    require(
        "com.apple.developer.networking.networkextension" not in settings,
        "Retired Network Extension entitlement must not remain",
    )
    require(
        "com.apple.developer.system-extension.install" not in settings,
        "Retired system-extension entitlement must not remain",
    )
    require(
        "com.apple.security.application-groups" not in settings,
        "Mac GUI must not use the retired shared policy container",
    )


def main():
    root = ROOT / "macos"
    project = root / "HardPause.xcodeproj/project.pbxproj"
    data = subprocess.check_output(["plutil", "-convert", "json", "-o", "-", str(project)])
    objects = json.loads(data)["objects"]
    validate_target_mappings(objects, ENTITLED_TARGETS)
    validate_mascot_resources(objects)
    validate_deployment(objects, "26.0")
    validate_macos_products(objects)
    validate_macos_service_packaging(objects)
    for target, relative in ENTITLED_TARGETS.items():
        path = root / relative
        settings = plistlib.loads(path.read_bytes())
        validate_macos_entitlements(settings)
        if target == "HardPause":
            require(settings.get("keychain-access-groups") == [BACKUP_KEYCHAIN_GROUP], path)
        else:
            require("keychain-access-groups" not in settings, path)
    print("Validated Mac capabilities and generated target settings.")


if __name__ == "__main__":
    main()
