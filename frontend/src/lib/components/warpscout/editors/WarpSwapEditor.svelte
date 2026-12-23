<script lang="ts">
	import { untrack } from 'svelte';
	import { api } from '$lib/api/client';
	import { m } from '$lib/i18n';
	import { LoadError } from '$lib/components/layout';
	import { Button, Dropdown, EditorShell } from '$lib/components/ui';
	import type { DropdownOption } from '$lib/components/ui';
	import { notifications } from '$lib/stores/notifications';
	import type { WarpHit } from '$lib/types/warpscout';
	import { notifyActionFailure, reasonText } from '$lib/utils/failure';
	import type { FreeVpnState } from '../freeVpnState.svelte';
	import WarpWatchToggle from '../WarpWatchToggle.svelte';
	import {
		awg3SummaryTag,
		countryFlag,
		modeLabel,
		sanitizeConfig,
		sanitizeFilters,
		setProfileEnabled,
		signatureProfileLabel,
		targetKey,
		targetOptionDescription,
		targetSelectable,
		warpCause,
	} from '../warpscoutUi';

	interface Props {
		st: FreeVpnState;
		/** Узел, на который подменяется адрес. Окно монтируется на время правки. */
		hit: WarpHit;
		/** Туннель переведён на узел: владелец перечитывает состояние и туннели. */
		ondone: () => Promise<void>;
		onclose: () => void;
	}

	let { st, hit, ondone, onclose }: Props = $props();

	const targets = $derived(st.targets);
	// Фильтры поиска: протокол и фильтры профиля автопилота.
	const filters = $derived(st.scanFilters);
	// Сохранённая обфускация, не черновик окна обфускации.
	const globalAwg = $derived(st.ws?.config.awg);
	const autoRename = $derived(st.ws?.config.autoRename !== false);

	const options = $derived.by((): DropdownOption[] =>
		[...targets]
			.sort((a, b) => Number(targetSelectable(b)) - Number(targetSelectable(a)))
			.map((t) => ({
				value: targetKey(t.mode, t.id),
				label: `${t.name}${t.iface ? ` (${t.iface})` : ''}`,
				description: targetOptionDescription(t),
				disabled: !targetSelectable(t),
				group: modeLabel(t.mode),
			})),
	);
	const anyTarget = $derived(targets.some(targetSelectable));

	const initialTarget = untrack(() => {
		const first = targets.find(targetSelectable);
		return first ? targetKey(first.mode, first.id) : '';
	});
	let target = $state(initialTarget);
	const selectedTarget = $derived(targets.find((x) => targetKey(x.mode, x.id) === target));
	const effectiveAwg = $derived(hit.awg ?? globalAwg);
	const protoIncompatible = $derived(filters.protocol === 'wg' && selectedTarget?.mode === 'native');
	// Туннель уже в профиле автопилота: сервер на «следить» завёл бы новый профиль
	// вместо него, поэтому настройки прежнего остаются только без этого запроса.
	const profile = $derived.by(() => {
		const own = (st.ws?.config.profiles ?? []).filter((p) => targetKey(p.targetMode, p.targetId) === target);
		return own.find((p) => p.enabled) ?? own.at(0);
	});
	let autopilot = $state(false);
	let applying = $state(false);
	const dirty = $derived(target !== initialTarget || autopilot);

	async function submit(): Promise<void> {
		const t = selectedTarget;
		if (!t || protoIncompatible) return;
		const watch = autopilot && !profile?.enabled;
		const resume = watch ? profile?.id : undefined;
		applying = true;
		try {
			const res = await api.warpscoutApply({
				action: 'swap',
				endpoint: hit.endpoint,
				colo: hit.colo || undefined,
				mode: t.mode,
				targetId: t.id,
				protocol: filters.protocol,
				awg: filters.protocol === 'awg' ? hit.awg : undefined,
				enableAutopilot: watch && !resume,
				filters: watch && !resume ? sanitizeFilters(filters) : undefined,
			});
			notifications.success(m.warpscout_swapped_ok({ name: t.name, endpoint: hit.endpoint }));
			if (watch && !resume && !res.profileId) notifications.warning(m.freevpn_watch_not_enabled({ name: t.name }));
			onclose();
			await ondone();
			if (resume) await resumeProfile(resume, t.name);
		} catch (e) {
			notifyActionFailure(m.freevpn_fail_swap(), warpCause(e));
		} finally {
			applying = false;
		}
	}

	/** Включить остановленный профиль туннеля `name` с его же настройками. Узел уже заменён: отказ — предупреждение. */
	async function resumeProfile(id: string, name: string): Promise<void> {
		const failed = (e: unknown) => {
			notifications.warning(m.freevpn_watch_not_enabled({ name }), { details: reasonText(e) });
		};
		const c = $state.snapshot(st.ws?.config);
		if (!c?.profiles.some((p) => p.id === id)) return failed(m.freevpn_watch_profile_gone());
		setProfileEnabled(c, id, true);
		const next = sanitizeConfig(c);
		await st.saveConfig({ profiles: next.profiles, activeProfileId: next.activeProfileId }, failed);
	}
</script>

<EditorShell
	title={m.warpscout_modal_swap_title()}
	description={m.freevpn_drawer_desc_swap()}
	{dirty}
	locked={applying}
	{onclose}
>
	<div class="editor-form">
		<p class="kv-desc">
			{m.warpscout_modal_new_ep()} <span class="kv-mono">{hit.endpoint}</span>
			{#if hit.colo}· {hit.colo}{/if}
			{#if hit.loc}{countryFlag(hit.loc)} {hit.loc}{/if}
		</p>
		{#if st.targetsError}
			<LoadError title={m.freevpn_targets_failed()} error={st.targetsError} onretry={() => st.reloadTargets()} />
		{:else if targets.length === 0}
			<p class="field-callout-warn">{m.warpscout_no_tunnels()}</p>
		{:else}
			<Dropdown
				label={m.warpscout_field_tunnel()}
				value={target}
				{options}
				fullWidth
				onchange={(v) => {
					target = v;
					autopilot = false;
				}}
			/>
			{#if !anyTarget}
				<p class="field-callout-warn">{m.warpscout_no_warp_tunnels()}</p>
			{:else if protoIncompatible}
				<p class="field-callout-warn">{m.warpscout_swap_native_wg_incompatible()}</p>
			{/if}
		{/if}
		{#if !autoRename && selectedTarget}
			<p class="kv-muted">{m.warpscout_swap_autorename_off({ name: selectedTarget.name })}</p>
		{/if}
		{#if profile?.enabled}
			<p class="kv-muted">{m.freevpn_watch_already({ name: profile.name })}</p>
		{:else}
			<WarpWatchToggle {st} checked={autopilot} {target} onchange={(v) => (autopilot = v)} />
		{/if}
		<details class="kv-more">
			<summary>{m.tunnel_edit_advanced()}</summary>
			{#if filters.protocol === 'wg'}
				<p class="kv-muted">{m.warpscout_swap_obf_wg()}</p>
			{:else if effectiveAwg}
				{@const awg3Tag = awg3SummaryTag(effectiveAwg)}
				<p class="kv-muted">
					{m.warpscout_swap_obf_awg({
						profile: signatureProfileLabel(effectiveAwg.signatureProfile),
						jc: String(effectiveAwg.jc),
						jmin: String(effectiveAwg.jmin),
						jmax: String(effectiveAwg.jmax),
					})}{#if effectiveAwg.generatedDomain} · <span class="kv-mono">{effectiveAwg.generatedDomain}</span>{/if}{#if awg3Tag} · {awg3Tag}{/if}
				</p>
			{/if}
		</details>
	</div>
	{#snippet actions(cancel)}
		<Button variant="primary" loading={applying} disabled={!target || !anyTarget || protoIncompatible} onclick={submit}>
			{m.warpscout_swap_btn()}
		</Button>
		<Button variant="ghost" onclick={cancel} disabled={applying}>
			{m.common_cancel()}
		</Button>
	{/snippet}
</EditorShell>

<style>
	.editor-form {
		display: flex;
		flex-direction: column;
		gap: 18px;
	}
	/* Поля окна уже разделены отступом. */
	.kv-more {
		margin-top: 0;
	}
	.editor-form .kv-desc,
	.editor-form .kv-muted {
		margin: 0;
	}
</style>
