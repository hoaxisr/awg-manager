// Туннели компонентов: перечитываются по подсказке `module-tunnels` и на `connected`, опроса нет.
import { listModuleTunnels, type ModuleTunnel } from '$lib/api/moduleTunnels';
import { followChecks } from './checkStream';
import { createPollingStore } from './polling';
import { registerStore } from './storeRegistry';

export const moduleTunnels = createPollingStore<ModuleTunnel[]>(listModuleTunnels, { staleTime: 5_000 });

registerStore('module-tunnels', moduleTunnels);
followChecks(moduleTunnels);
