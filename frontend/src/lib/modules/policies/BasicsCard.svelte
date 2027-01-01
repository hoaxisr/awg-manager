<!-- «Основное»: название и «не брать маршруты роутера»; записываются кнопкой. -->
<script lang="ts">
	import PageCard from '$lib/components/routing/PageCard.svelte';
	import { Button, Input, Toggle } from '$lib/components/ui';
	import LeaveGuard from '$lib/components/ui/LeaveGuard.svelte';
	import { m } from '$lib/i18n';
	import type { Draft, Writes } from './state.svelte';
	import type { Policy } from './types';

	let { policy, writes }: { policy: Policy; writes: Writes } = $props();

	const title = $derived(writes.draft?.title ?? policy.title);
	const standalone = $derived(writes.draft?.standalone ?? policy.standalone);
	/** Только то, что разошлось с роутером. */
	const change = $derived({
		...(title.trim() !== policy.title && { description: title.trim() }),
		...(standalone !== policy.standalone && { standalone }),
	});
	const dirty = $derived(Object.keys(change).length > 0);

	function type(next: Omit<Draft, 'rev'>) {
		writes.draft = { rev: policy.rev, ...writes.draft, ...next };
	}

	async function save(e: SubmitEvent) {
		e.preventDefault();
		if (await writes.edit(policy, change, writes.draft?.rev)) writes.draft = null;
	}
</script>

<PageCard id="basics" title={m.m_policies_basics()}>
	<form onsubmit={save}>
		<div class="name">
			<Input label={m.m_policies_name()} value={title} oninput={(v) => type({ title: v })} disabled={writes.request.busy} fullWidth />
		</div>
		<Toggle
			label={m.m_policies_standalone()}
			hint={m.m_policies_standalone_hint()}
			checked={standalone}
			onchange={(on) => type({ standalone: on })}
			disabled={writes.request.busy}
			controlled
			spinner="none"
		/>
		<div class="save">
			<Button type="submit" size="md" variant="primary" disabled={!dirty || !title.trim() || writes.request.busy}>{m.common_save()}</Button>
		</div>
	</form>
</PageCard>

<LeaveGuard {dirty} text={m.m_policies_leave()} ondiscard={() => (writes.draft = null)} />

<style>
	form {
		display: flex;
		flex-direction: column;
		align-items: flex-start;
		gap: 14px;
	}

	.name {
		width: 100%;
		max-width: 420px;
	}

	.save {
		align-self: flex-end;
	}
</style>
