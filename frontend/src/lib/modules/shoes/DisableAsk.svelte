<!-- Выключение маршрутизации: DNS shoes прописан в роутере — сначала спросить (B52). -->
<script lang="ts">
	import { ConfirmModal } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import { getRouterDns } from './api';

	interface Props {
		/** Адрес DNS shoes из состояния. */
		dns: string;
		ondisable: () => void;
	}

	let { dns, ondisable }: Props = $props();
	let open = $state(false);

	/** Читается в момент нажатия. Не прочиталось — спросить. */
	export async function ask(): Promise<void> {
		const listed = await getRouterDns().then((r) => r.listed, () => true);
		if (listed) open = true;
		else ondisable();
	}
</script>

<ConfirmModal
	{open}
	title={m.m_shoes_off_title()}
	message={m.m_shoes_off_text({ dns })}
	confirmLabel={m.m_shoes_off_confirm()}
	onConfirm={() => {
		open = false;
		ondisable();
	}}
	onClose={() => (open = false)}
/>
