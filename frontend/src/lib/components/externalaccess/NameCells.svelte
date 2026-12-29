<!-- Ячейки имени KeenDNS: состояние с причиной и действия. -->
<script lang="ts">
	import type { PublicationRow } from '$lib/api/externalAccess';
	import { Button } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import type { ReasonView } from '$lib/utils/reasonView';
	import AccessStatus from './AccessStatus.svelte';
	import type { NameRetry, NameSection } from './nameRetry.svelte';

	interface Props {
		state: PublicationRow['state'];
		/** Компонент остановлен: запись на месте, а адрес не отвечает. */
		stopped?: boolean;
		reason?: ReasonView;
		retry: NameRetry;
		section: NameSection;
		onDisconnect: () => void;
	}

	// `state` в разметке занял бы имя руны.
	let { state: record, stopped = false, reason, retry, section, onDisconnect }: Props = $props();

	const broken = $derived(record !== 'applied');
	const works = $derived(!broken && !stopped);
	const checking = $derived(broken && retry.busy);
</script>

<td>
	{#if checking}
		<AccessStatus text={m.extaccess_checking()} />
	{:else}
		<AccessStatus dot={works ? 'success' : 'error'} text={works ? m.extaccess_works() : m.extaccess_broken()} {reason} />
	{/if}
</td>
<td class="action">
	<div class="kv-links">
		{#if broken}
			<Button variant="link" disabled={checking} onclick={() => retry.send(section)}>{m.common_retry()}</Button>
		{/if}
		<Button variant="link" disabled={checking} onclick={onDisconnect}>{m.extaccess_disconnect()}</Button>
	</div>
</td>

<style>
	.kv-links {
		flex-wrap: nowrap;
		justify-content: flex-end;
		margin-top: 0;
	}

	/* Та же граница, на которой .kv-table складывается в блоки. */
	@media (max-width: 760px) {
		.kv-links {
			justify-content: flex-start;
		}
	}
</style>
