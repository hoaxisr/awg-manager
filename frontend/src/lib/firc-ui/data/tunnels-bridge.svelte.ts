// awgm: свой файл, по образцу groups-bridge — стор туннелей для охраны ухода со
// вкладки AWGM Route в панели (FircUiRoot.hasUnsavedFircUi).
import type { TunnelsStore } from "../modules/tunnels/tunnels.svelte";

export const tunnelsBridge = $state<{ store: TunnelsStore | null }>({ store: null });
