<!-- Под состоянием туннеля: почему PhobosWG не работает и что нажать. Рабочий движок о себе не напоминает. -->
<script lang="ts">
	import { onMount } from 'svelte';
	import Notice from '$lib/components/routing/Notice.svelte';
	import { Button, Meter } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import { notifyActionFailure } from '$lib/utils/failure';
	import { formatBytes } from '$lib/utils/format';
	import { downloadEngine, startTunnel, type Row, type State } from './api';
	import ComponentNotice from './ComponentNotice.svelte';
	import { phobosState, watchDownload, type Component } from './state.svelte';
	import { causeText } from './texts';

	interface Props {
		component: Component;
		state: State | null;
		row: Row | null;
		/** «Задать ключ»: открыть вкладку с полем. */
		onsetkey: () => void;
	}

	let { component, state: data, row, onsetkey }: Props = $props();

	const engine = $derived(data?.engine);
	const alive = $derived(!!data?.tunnels.some((t) => t.state === 'running' || t.state === 'starting'));
	const progress = $derived(engine?.progress);
	let busy = $state(false);
	onMount(watchDownload);

	async function run(action: string, send: () => Promise<unknown>): Promise<void> {
		busy = true;
		try {
			await send();
			await phobosState.refetch();
		} catch (e) {
			notifyActionFailure(action, e);
		}
		busy = false;
	}
</script>

{#snippet again()}
	<Button variant="primary" size="md" loading={busy} onclick={() => void run(m.m_phobos_download_failed(), downloadEngine)}>
		{m.m_phobos_download_again()}
	</Button>
{/snippet}
{#snippet againQuiet()}
	<Button size="md" loading={busy} onclick={() => void run(m.m_phobos_download_failed(), downloadEngine)}>{m.m_phobos_download_again()}</Button>
{/snippet}
{#snippet start()}
	<Button variant="primary" size="md" loading={busy} onclick={() => row && void run(m.m_phobos_start_failed(), () => startTunnel(row.id))}>
		{m.m_phobos_start()}
	</Button>
{/snippet}
{#snippet key()}<Button variant="primary" size="md" onclick={onsetkey}>{m.m_phobos_set_key()}</Button>{/snippet}

{#if component === 'absent' || component === 'down'}
	<div class="plates"><ComponentNotice absent={component === 'absent'} text={m.m_phobos_component_for_card()} /></div>
{:else}
	<div class="plates">
		{#if engine?.state === 'downloading'}
			<Notice text={alive ? m.m_phobos_engine_updating_text() : m.m_phobos_engine_downloading_text()}>
				<b>{alive ? m.m_phobos_engine_updating({ version: engine.version }) : m.m_phobos_engine_downloading()}</b>
				{#if progress && progress.total}
					<div class="load">
						<div><Meter share={progress.done / progress.total} /></div>
						<span>{Math.round((100 * progress.done) / progress.total)} %, {formatBytes(progress.done, 1)} / {formatBytes(progress.total, 1)}</span>
					</div>
				{/if}
			</Notice>
		{:else if engine?.state === 'missing'}
			<Notice tone="error" text={m.m_phobos_engine_missing_text({ reason: causeText(engine.reasonCode) })} details={engine.reason} actions={again}>
				<b>{m.m_phobos_engine_missing()}</b>
			</Notice>
		{:else if engine?.state === 'damaged'}
			<Notice tone="error" text={m.m_phobos_engine_damaged_text()} details={engine.reason} actions={again}>
				<b>{m.m_phobos_engine_damaged()}</b>
			</Notice>
		{:else if engine?.state === 'outdated'}
			<Notice
				tone="warn"
				text={m.m_phobos_engine_old_text({ version: engine.activeVersion ?? '', reason: causeText(engine.reasonCode) })}
				details={engine.reason}
				actions={againQuiet}
			>
				<b>{m.m_phobos_engine_old({ version: engine.version })}</b>
			</Notice>
		{/if}
		{#if row?.state === 'error'}
			<Notice tone="error" text={causeText(row.reasonCode)} details={row.reason} actions={start}><b>{m.m_phobos_broken()}</b></Notice>
		{:else if row?.state === 'no_address'}
			<Notice tone="error" text={causeText(row.reasonCode)} details={row.reason}><b>{m.m_phobos_no_address()}</b></Notice>
		{:else if row?.state === 'no_params'}
			<Notice tone="error" text={causeText(row.reasonCode)} details={row.reason} actions={key}><b>{m.m_phobos_no_key()}</b></Notice>
		{/if}
	</div>
{/if}

<style>
	.plates {
		display: flex;
		flex-direction: column;
		gap: 12px;
		margin-bottom: 16px;
	}

	.plates:empty {
		display: none;
	}

	b {
		font-weight: 500;
	}

	.load {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 4px 12px;
		margin: 8px 0 6px;
		font-size: 13px;
		color: var(--color-text-secondary);
	}

	.load div {
		flex: 0 1 360px;
		min-width: 160px;
	}
</style>
