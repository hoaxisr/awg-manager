<script lang="ts">
	import { m } from '$lib/i18n';
	import { Dropdown, type DropdownOption } from '$lib/components/ui';
	import type { DesyncDraft } from './desyncDraft';

	// Общий для desync и desync2 блок Adaptive (решение владельца 08.12, п.11).
	interface Props {
		draft: DesyncDraft;
		hint: string;
	}
	let { draft = $bindable(), hint }: Props = $props();

	const boolOptions: DropdownOption<DesyncDraft['auto_tune']>[] = [
		{ value: '', label: m.routing_desync_by_preset() },
		{ value: 'on', label: m.routing_desync_on() },
		{ value: 'off', label: m.routing_desync_off() },
	];
</script>

<div class="form-section form-section-divided"><div class="section-label">Adaptive</div></div>
<div class="field">
	<div class="lbl">auto_tune</div>
	<Dropdown bind:value={draft.auto_tune} options={boolOptions} fullWidth />
	<div class="type-hint">{hint}</div>
</div>
<div class="row3">
	<label class="field">
		<div class="lbl">max_attempts</div>
		<input bind:value={draft.max_attempts} inputmode="numeric" placeholder="3" />
	</label>
	<label class="field">
		<div class="lbl">max_concurrent</div>
		<input bind:value={draft.max_concurrent} inputmode="numeric" placeholder="2" />
	</label>
	<label class="field">
		<div class="lbl">max_entries</div>
		<input bind:value={draft.max_entries} inputmode="numeric" placeholder="1024" />
	</label>
</div>
<div class="row2">
	<label class="field">
		<div class="lbl">ttl</div>
		<input bind:value={draft.adaptive_ttl} placeholder="24h" />
	</label>
	<label class="field">
		<div class="lbl">timeout</div>
		<input bind:value={draft.adaptive_timeout} placeholder="10s" />
	</label>
</div>

<div class="row2">
	<label class="field">
		<div class="lbl">max_buffer</div>
		<input bind:value={draft.max_buffer} inputmode="numeric" placeholder="32768" />
	</label>
	<label class="field">
		<div class="lbl">network_id</div>
		<input bind:value={draft.network_id} placeholder="wan-1" />
	</label>
</div>

<style>
	.row3 {
		display: grid;
		grid-template-columns: repeat(3, minmax(0, 1fr));
		gap: 0.5rem;
	}

	@media (max-width: 560px) {
		.row3 {
			grid-template-columns: 1fr;
		}
	}
</style>
