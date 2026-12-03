import { For, Show, createSignal } from "solid-js";
import { SettingsSectionProps } from "../../../../../types/settings/types";
import { commands, InstallationSettings, RuntimeInstallation } from "../../../../../bindings";
import PageGroup from "../../Components/PageGroup";
import LoadingPage from "../../../../LoadingPage-01/LoadingPage";
import LabelCheckboxSettings from "../../Components/UI/LabelCheckbox/LabelCheckbox";
import TextInput from "../../../../../components/UI/TextInput/TextInput";
import { onSettledAsync } from "../../../../../lib/solidCompat";
import { ChevronDown } from "lucide-solid";
import { RUNTIME_CATALOG_CHANGED_EVENT } from "../../../../../services/runtimeCatalog";

/**
 * Installation settings component.
 * Following SolidJS best practices: props accessed as props.X, not destructured.
 */
export default function InstallSettingsPart(props: SettingsSectionProps<InstallationSettings>) {
    const [runtimeOptions, setRuntimeOptions] = createSignal<RuntimeInstallation[]>([]);

    const refreshRuntimeOptions = async () => {
        try {
            const runtimes = await commands.discoverRuntimeInstallations();
            setRuntimeOptions(runtimes.filter((runtime) => runtime.kind !== "Native"));
        } catch (error) {
            console.warn("Failed to discover runtimes for installation defaults", error);
        }
    };

    onSettledAsync(async () => {
        const handleCatalogChanged = () => { void refreshRuntimeOptions(); };
        window.addEventListener(RUNTIME_CATALOG_CHANGED_EVENT, handleCatalogChanged);
        await refreshRuntimeOptions();
        return () => window.removeEventListener(RUNTIME_CATALOG_CHANGED_EVENT, handleCatalogChanged);
    });

    const selectedRuntimeValue = () => {
        const settings = props.settings();
        if (!settings.default_runtime || !settings.default_runtime_path) return "";
        return `${settings.default_runtime}::${settings.default_runtime_path}`;
    };

    const savedRuntimeIsDiscovered = () =>
        runtimeOptions().some((runtime) =>
            runtime.kind === props.settings().default_runtime &&
            runtime.executable_path === props.settings().default_runtime_path,
        );

    const handleRuntimeChange = (value: string) => {
        if (!value) {
            props.handleTextCheckChange?.("installation_settings.default_runtime", "");
            props.handleTextCheckChange?.("installation_settings.default_runtime_path", "");
            return;
        }
        const separator = value.indexOf("::");
        if (separator < 0) return;
        props.handleTextCheckChange?.("installation_settings.default_runtime", value.slice(0, separator));
        props.handleTextCheckChange?.("installation_settings.default_runtime_path", value.slice(separator + 2));
    };

    return (
        <Show when={props.settings} fallback={<LoadingPage />}>
            <PageGroup title="Installation Settings">
                <LabelCheckboxSettings
                    text="Enable Auto-Install"
                    typeText="Will install the game directly after downloading"
                    checked={props.settings().auto_install}
                    action={() => props.handleSwitchCheckChange?.("installation_settings.auto_install")}
                />
                <LabelCheckboxSettings
                    text="Enable Auto-Clean"
                    typeText="Will clean the game's setup after installing and introducing the path in library"
                    checked={props.settings().auto_clean}
                    action={() => props.handleSwitchCheckChange?.("installation_settings.auto_clean")}
                />
                <LabelCheckboxSettings
                    text="Automatically add installed games to Steam"
                    typeText="Adds non-Steam shortcuts through SteamClient when available, with a desktop-wrapper fallback"
                    checked={props.settings().auto_add_to_steam ?? false}
                    action={() => props.handleSwitchCheckChange?.("installation_settings.auto_add_to_steam")}
                />
                <div class="flex flex-col gap-2 rounded-lg border border-secondary-20 bg-popup-background p-4">
                    <div>
                        <p class="font-medium text-text">Managed runtime directory</p>
                        <p class="text-xs text-muted">Optional folder containing Proton or other managed runtime installations</p>
                    </div>
                    <TextInput
                        value={props.settings().runtime_directory ?? ""}
                        placeholder="/path/to/compatibilitytools.d"
                        onInput={(value) => props.handleTextCheckChange?.("installation_settings.runtime_directory", value)}
                    />
                </div>
                <div class="flex flex-col gap-2 rounded-lg border border-secondary-20 bg-popup-background p-4">
                    <div>
                        <p class="font-medium text-text">Game installation directory</p>
                        <p class="text-xs text-muted">Setup installers use a separate game folder inside this directory. Leave empty to place games beside their download folder.</p>
                    </div>
                    <TextInput
                        value={props.settings().game_install_directory ?? ""}
                        placeholder="/path/to/games"
                        onInput={(value) => props.handleTextCheckChange?.("installation_settings.game_install_directory", value)}
                    />
                </div>
                <div class="flex flex-col gap-2 rounded-lg border border-secondary-20 bg-popup-background p-4">
                    <div>
                        <p class="font-medium text-text">Default game runtime</p>
                        <p class="text-xs text-muted">New games use this runtime. Individual game settings can still override it.</p>
                    </div>
                    <div class="relative">
                        <select
                            value={selectedRuntimeValue()}
                            onChange={(event) => handleRuntimeChange(event.currentTarget.value)}
                            class="runtime-default-select w-full rounded-lg border border-secondary-20 px-4 py-2.5 pr-10 focus:outline-none"
                        >
                            <option value="">Native / system default</option>
                            <Show when={!savedRuntimeIsDiscovered() && selectedRuntimeValue()}>
                                <option value={selectedRuntimeValue()}>
                                    Saved {props.settings().default_runtime} — {props.settings().default_runtime_path}
                                </option>
                            </Show>
                            <For each={runtimeOptions()}>
                                {(runtime) => (
                                    <option value={`${runtime.kind}::${runtime.executable_path}`}>
                                        {runtime.name}{runtime.version ? ` (${runtime.version})` : ""} — {runtime.source}
                                    </option>
                                )}
                            </For>
                        </select>
                        <ChevronDown
                            size={16}
                            aria-hidden="true"
                            class="pointer-events-none absolute right-3 top-1/2 -translate-y-1/2 text-text"
                        />
                    </div>
                </div>
                <LabelCheckboxSettings
                    text="Enable 2GB Limit for installation"
                    typeText="Will be automatically enabled if you have 8GB or less"
                    checked={props.settings().two_gb_limit}
                    action={() => props.handleSwitchCheckChange?.("installation_settings.two_gb_limit")}
                />
            </PageGroup>
        </Show>
    );
}
