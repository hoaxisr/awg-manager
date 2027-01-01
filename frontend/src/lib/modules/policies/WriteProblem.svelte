<!-- Что не так с последней записью: политику изменили, роутер отказал или запрос не прошёл. -->
<script lang="ts">
	import { ApiError } from '$lib/api/core';
	import Notice from '$lib/components/routing/Notice.svelte';
	import { m } from '$lib/i18n';
	import { failureText } from '$lib/utils/failure';
	import type { Writes } from './state.svelte';

	let { writes }: { writes: Writes } = $props();

	const error = $derived(writes.request.error);
	/** Что роутер ответил на команду. */
	const refused = $derived(
		error instanceof ApiError && error.code === 'ndms_rejected'
			? ((error.details?.errors as { message: string }[] | undefined) ?? []).map((e) => e.message).join('; ')
			: '',
	);
</script>

{#if writes.stale}
	<Notice tone="warn">{m.m_policies_stale()}</Notice>
{:else if refused}
	<Notice tone="error">{m.m_policies_refused({ reason: refused })}</Notice>
{:else if error}
	<Notice tone="error" text={error instanceof ApiError && error.status >= 500 ? m.m_policies_unsure() : ''}>
		{failureText(m.m_policies_write_failed(), error)}
	</Notice>
{/if}
