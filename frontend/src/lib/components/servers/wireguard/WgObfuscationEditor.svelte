<script lang="ts">
	// Окно «Обфускация» нашего сервера — бывшая страница /servers/managed-asc.
	// Параметры читаются один раз при открытии; «Сохранить» — прежний запрос
	// setManagedServerASC.
	import { onMount, untrack } from 'svelte';
	import { m, uiText, type UiText } from '$lib/i18n';
	import { api } from '$lib/api/client';
	import { notifications } from '$lib/stores/notifications';
	import { servers } from '$lib/stores/servers';
	import type { ASCParams, ASCParamsExtended, SystemInfo } from '$lib/types';
	import { ASCEditor } from '$lib/components/asc';
	import { LoadError } from '$lib/components/layout';
	import { Button, EditorShell, VersionBadge } from '$lib/components/ui';
	import { applyDisabledASCState, isZeroASCState, validateASCBeforeSave } from '$lib/utils/asc-validation';
	import { generateASCParams } from '$lib/utils/asc-generator';
	import { classifyAwgVersionFromAsc } from '$lib/utils/classifyAwgVersion';
	import { asc3ConfLines, headerProtectionKey } from '$lib/utils/asc3Conf';

	interface Props {
		serverId: string;
		/** Название сервера — в заголовке окна. */
		name: string;
		/** Клиентов у сервера сейчас: им понадобятся новые конфигурации. */
		peerCount: number;
		onclose: () => void;
		/** Записано: сводка раздела перечитывает параметры. */
		onsaved?: () => void;
	}

	let { serverId, name, peerCount, onclose, onsaved }: Props = $props();

	let params = $state<ASCParams | null>(null);
	let loadedJson = $state('');
	let systemInfo = $state<SystemInfo | null>(null);
	let loading = $state(true);
	let loadError = $state.raw<unknown>(null);
	let saveError = $state<UiText>('');
	let busy = $state(false);

	// Параметры 3.x (#688) задаются при создании и общие для всех клиентов: смена
	// отключит каждого, поэтому здесь только показ, а запись переносит их как
	// есть (KeepASC3). Признак 3.x — ключ защиты заголовков, как на бэкенде:
	// именно при нём прошивка требует S ≥ 12.
	const headerKey = $derived(headerProtectionKey(params));
	const awg31Rows = $derived(headerKey ? asc3ConfLines(params).map((l) => l.split(' = ')) : []);
	const canClear = $derived(params !== null && !isZeroASCState(params));
	const dirty = $derived(params !== null && JSON.stringify($state.snapshot(params)) !== loadedJson);

	// Правка параметров снимает сообщение прошлой попытки.
	$effect(() => {
		JSON.stringify(params);
		untrack(() => (saveError = ''));
	});

	async function load(): Promise<void> {
		loading = true;
		loadError = null;
		try {
			const [asc, info] = await Promise.all([api.getManagedServerASC(serverId), api.getSystemInfo()]);
			params = asc;
			loadedJson = JSON.stringify(asc);
			systemInfo = info;
		} catch (e) {
			loadError = e;
		} finally {
			loading = false;
		}
	}

	onMount(load);

	function generate(): void {
		if (!params) return;
		const extended = systemInfo?.supportsExtendedASC ?? false;
		const generated = generateASCParams({ extended, hRanges: systemInfo?.supportsHRanges ?? false });
		// Сервер 3.x (#688): при защите заголовков прошивка отвергает S < 12,
		// а H шифруются — 1..4. max() сдвигает распределение S3/S4 к 12 —
		// для обфускации неважно.
		if (headerKey) {
			Object.assign(generated, {
				s3: Math.max(generated.s3 ?? 0, 12),
				s4: Math.max(generated.s4 ?? 0, 12),
				h1: '1',
				h2: '2',
				h3: '3',
				h4: '4',
			});
		}
		params = extended
			? ({
					// Ключи 3.x остаются в объекте: без них повторная генерация
					// не узнает сервер 3.1 и даст S < 12.
					...params,
					...generated,
					s3: generated.s3!,
					s4: generated.s4!,
					i1: '',
					i2: '',
					i3: '',
					i4: '',
					i5: '',
				} satisfies ASCParamsExtended)
			: generated;
		notifications.success(m.servers_asc_generated());
	}

	function clear(): void {
		if (!params) return;
		applyDisabledASCState(params);
		notifications.success(m.servers_asc_prepared_to_disable());
	}

	async function save(): Promise<void> {
		if (!params || busy) return;
		const errors = validateASCBeforeSave(params);
		if (errors.length > 0) {
			saveError = errors.join('; ');
			return;
		}
		busy = true;
		saveError = '';
		try {
			servers.applyMutationResponse(await api.setManagedServerASC(serverId, $state.snapshot(params) as ASCParams));
			notifications.success(m.system_tunnels_obfuscation_saved());
			if (peerCount > 0) notifications.warning(m.servers_asc_clients_reconfigure({ count: peerCount }), 12000);
			onsaved?.();
			onclose();
		} catch (e) {
			const error = e instanceof Error ? e.message : m.system_tunnels_save_failed();
			saveError = () => m.servers_wg_save_failed({ error });
		} finally {
			busy = false;
		}
	}
</script>

<EditorShell
	title={m.servers_wg_obf_editor_title({ name })}
	description={m.servers_wg_obf_editor_desc()}
	{dirty}
	locked={busy}
	{onclose}
	aside={tools}
>
	{#if loading}
		<p class="kv-muted">{m.tunnels_loading()}</p>
	{:else if loadError}
		<LoadError title={m.servers_asc_load_failed()} error={loadError} onretry={load} />
	{:else if params}
		<ASCEditor bind:params signatureModes="none" idPrefix="managed-" />
	{/if}
	{#if saveError}
		<p class="field-callout-warn" role="alert">{uiText(saveError)}</p>
	{/if}

	{#snippet actions(cancel)}
		<Button variant="primary" onclick={save} loading={busy} disabled={!params || busy}>{m.common_save()}</Button>
		<Button variant="ghost" disabled={busy} onclick={cancel}>{m.common_cancel()}</Button>
	{/snippet}
</EditorShell>

{#snippet tools()}
	<h3 class="editor-group-title">{m.servers_wg_obf_group_tools()}</h3>
	<p class="kv-desc">{m.servers_wg_obf_tools_desc()}</p>
	<div class="kv-actions">
		<Button variant="secondary" disabled={!params || busy} onclick={generate}>{m.servers_asc_generate_params()}</Button>
		{#if canClear}
			<Button variant="secondary" disabled={busy} onclick={clear}>{m.servers_asc_clear()}</Button>
		{/if}
	</div>
	{#if awg31Rows.length}
		<h3 class="editor-group-title">
			<VersionBadge kind="awg" value={classifyAwgVersionFromAsc(params)} />
		</h3>
		<p class="kv-desc">{m.servers_asc_awg31_readonly()}</p>
		<div>
			{#each awg31Rows as [label, value] (label)}
				<div class="kv-row">
					<span class="kv-label">{label}</span>
					<span class="kv-value kv-mono asc31-value">{value}</span>
				</div>
			{/each}
		</div>
	{/if}
{/snippet}

<style>
	/* Ключ защиты заголовков — длинная строка без пробелов. */
	.asc31-value {
		overflow-wrap: anywhere;
	}
</style>
