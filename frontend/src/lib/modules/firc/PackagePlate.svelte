<!-- Пакет firc не установлен или не подходит: вместо страницы. -->
<script lang="ts" module>
	/** Ручек `install`/`upgrade` у модуля ещё нет (задача 2 плана): с ними — `true`, вместо команды будет кнопка. */
	const HAS_PACKAGE_API: boolean = false;
</script>

<script lang="ts">
	import { Button } from '$lib/components/ui';
	import RouterCommand from '$lib/components/ui/RouterCommand.svelte';
	import { m } from '$lib/i18n';
	import type { FircStatus } from './api';
	import { opText } from './statusView';

	interface Props {
		status: FircStatus;
		busy: boolean;
		onaction: (kind: 'install' | 'upgrade') => void;
	}

	let { status: s, busy, onaction }: Props = $props();

	const absent = $derived(s.state === 'absent');
	/** Версия есть только у «ниже минимальной». */
	const old = $derived(!absent && s.version !== undefined);
	const kind = $derived(absent ? ('install' as const) : ('upgrade' as const));
	const title = $derived(
		absent ? m.m_firc_absent_title() : old ? m.m_firc_outdated_title() : m.m_firc_unsupported_title(),
	);
</script>

<div class="kv-plate">
	<b>{title}</b>
	<span>{absent ? m.m_firc_absent_text() : m.m_firc_outdated_text({ min: s.minVersion })}</span>
	{#if s.op.busy}
		<span role="status">{opText(s.op)}</span>
	{:else if HAS_PACKAGE_API}
		<div>
			<Button size="md" variant="primary" loading={busy} onclick={() => onaction(kind)}>
				{absent ? m.m_firc_install() : m.m_firc_upgrade()}
			</Button>
		</div>
	{:else}
		<span>{absent ? m.m_firc_absent_how() : m.m_firc_upgrade_how()}</span>
		<RouterCommand command="opkg update && opkg {absent ? 'install' : 'upgrade'} firc" />
	{/if}
	{#if s.reason}
		<details>
			<summary>{m.failure_details()}</summary>
			{s.reason}
		</details>
	{/if}
</div>
