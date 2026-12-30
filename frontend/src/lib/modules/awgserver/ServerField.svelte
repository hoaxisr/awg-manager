<!-- Поля сервера, общие для «Настроек» и окна создания. -->
<script lang="ts">
	import { Input } from '$lib/components/ui';
	import { m } from '$lib/i18n';

	interface Props {
		field: 'net' | 'port' | 'endpoint';
		value: string;
		hint?: string;
		error?: string;
		oninput?: () => void;
	}

	let { field, value = $bindable(), hint, error, oninput }: Props = $props();

	const attrs = $derived(
		{
			net: { label: m.m_awgserver_net_field(), spellcheck: false },
			port: { label: m.m_awgserver_port(), type: 'number' as const, min: '1', max: '65535' },
			endpoint: { label: m.m_awgserver_address(), spellcheck: false },
		}[field],
	);
</script>

<Input {...attrs} bind:value {hint} {error} {oninput} fullWidth />
