<!--
  Контейнер карточки «Обфускаторы»: статусы подсистем живут в своих сторах,
  поэтому установка и снос — здесь.
-->
<script lang="ts">
	import type { Snippet } from 'svelte';
	import { api } from '$lib/api/client';
	import { m } from '$lib/i18n';
	import { notifications } from '$lib/stores/notifications';
	import { downloadCause, retainedHint } from '$lib/utils/downloadProgress';
	import { obfuscatorInstallStatus } from '$lib/stores/obfuscatorInstall';
	import type { ObfuscatorSubsystem } from '$lib/types';
	import ObfuscatorBinariesCard from './ObfuscatorBinariesCard.svelte';
	import { pageState } from './pageState.svelte';

	interface Props {
		phobosKernel?: Snippet;
	}

	let { phobosKernel }: Props = $props();

	const OBFUSCATORS = [
		{ key: 'obf-phobos' as const, label: 'wg-obfuscator (Phobos)' },
	];
	const busyState = pageState<Record<string, boolean>>('obfuscator-busy', () => ({}));

	// Автоподписка `$store` работает только с идентификатором, поэтому
	// store'ы разложены по переменным.
	const phobosStore = obfuscatorInstallStatus['obf-phobos'];
	const statuses = $derived({
		'obf-phobos': $phobosStore.data,
	});

	async function run(
		subsystem: ObfuscatorSubsystem,
		action: () => Promise<void>,
		okMessage: string,
		failMessage: string,
	) {
		busyState[subsystem] = true;
		try {
			await action();
			notifications.success(okMessage);
		} catch (e) {
			notifications.error([e instanceof Error ? downloadCause(e.message) : failMessage, retainedHint(e)].filter(Boolean).join(' '));
		} finally {
			busyState[subsystem] = false;
			await obfuscatorInstallStatus[subsystem].refetch();
		}
	}

	const rows = $derived(
		OBFUSCATORS.map(({ key, label }) => {
			const st = statuses[key];
			return {
				key,
				label,
				present: st?.binariesPresent === true,
				hasDownload: st?.hasDownload === true,
				clearBlocked: st?.clearBlocked === true,
				recheck: () => void obfuscatorInstallStatus[key].refetch(),
				installAvailable: st?.installAvailable === true,
				updateAvailable: st?.updateAvailable === true,
				installedVersion: st?.installedVersion,
				installVersion: st?.installVersion,
				instances: st?.instances ?? 0,
				busy: busyState[key] === true || st?.installing === true,
				onclear: () => void run(key, () => api.obfuscatorClearDownload(key),
					m.settings_obf_clear_done(), m.settings_obf_clear_failed()),
				oninstall: () =>
					void run(key, () => api.obfuscatorInstall(key),
						m.settings_obf_installed({ label }), m.settings_obf_install_failed({ label })),
				onuninstall: () =>
					void run(key, () => api.obfuscatorUninstall(key),
						m.settings_obf_removed({ label }), m.settings_obf_remove_failed({ label })),
			};
		// Обфускатор без статуса и без возможности установки — не наша арка:
		// строка была бы мёртвой.
		}).filter((row) => row.present || row.installAvailable || row.hasDownload),
	);
</script>

<ObfuscatorBinariesCard {rows} {phobosKernel} />
