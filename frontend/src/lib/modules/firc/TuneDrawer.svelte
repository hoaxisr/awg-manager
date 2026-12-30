<!-- «Тонкая настройка» прокси: «Готово» — в черновик страницы. -->
<script lang="ts">
	import EditDrawer from '$lib/components/routing/EditDrawer.svelte';
	import { m } from '$lib/i18n';
	import SettingField from './SettingField.svelte';
	import type { Raw } from './settingKeys';
	import { TUNE_FIELDS, tuned, tuneId, tuneShown } from './tunnelFields';
	import type { TunnelConfig } from './tunnelTypes';

	interface Props {
		tunnel: TunnelConfig;
		/** Почему ускорение в ядре не работает, словами `fircd`. */
		tcpOff?: string;
		/** Поле, которое назвал `fircd` в отказе. */
		refused?: string;
		onedit: (change: Partial<TunnelConfig>) => void;
		onclose: () => void;
	}

	let { tunnel, tcpOff, refused, onedit, onclose }: Props = $props();

	let typed = $state.raw<Record<string, Raw>>({});
	const fields = $derived(TUNE_FIELDS.filter((f) => !f.when || f.when(tunnel)));
	const OFF: Record<string, () => string> = { acl: m.m_firc_tcp_off_acl, kernel: m.m_firc_tcp_off_kernel, refused: m.m_firc_tcp_off_refused };
	const hintOf = (key: string) =>
		key === 'kernelTcp' && tcpOff ? m.m_firc_tune_tcp_off({ why: OFF[tcpOff]?.() ?? tcpOff }) : undefined;

	/** `fircd` называет полный путь: `bandwidth.interval`, у списка — `checkUrls[0]`. */
	function names(f: (typeof TUNE_FIELDS)[number]): boolean {
		const path = f.group ? `${f.group}.${f.key}` : f.key;
		return refused === path || !!refused?.startsWith(`${path}[`);
	}

	function done() {
		onedit(tuned(tunnel, typed));
		onclose();
	}
</script>

<EditDrawer title={m.m_firc_tune()} ready touched={Object.keys(typed).length > 0} ondone={done} {onclose}>
	<p class="kv-desc">{m.m_firc_tune_empty()}</p>
	{#each fields as f (tuneId(f))}
		<SettingField
			field={f}
			value={typed[tuneId(f)] ?? tuneShown(tunnel, f)}
			hint={hintOf(f.key)}
			refused={names(f) && typed[tuneId(f)] === undefined}
			onchange={(v) => (typed = { ...typed, [tuneId(f)]: v })}
		/>
	{/each}
</EditDrawer>
