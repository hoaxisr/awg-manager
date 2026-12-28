// Открытые серверы iperf3 — список 2.x.
import type { SpeedServer } from '$lib/api/speedtest';

type Row = [country: string, provider: string, host: string, port: number];

const ROWS: Row[] = [
	['DE', 'Leaseweb', 'speedtest.fra1.de.leaseweb.net', 5201],
	['DE', 'Clouvider', 'fra.speedtest.clouvider.net', 5200],
	['DE', 'Wobcom', 'a209.speedtest.wobcom.de', 5201],
	['NL', 'Leaseweb', 'speedtest.ams1.nl.leaseweb.net', 5201],
	['NL', 'Clouvider', 'ams.speedtest.clouvider.net', 5200],
	['FI', 'Hostkey', 'spd-fisrv.hostkey.com', 5201],
	['SE', 'Kamel', 'speedtest.kamel.network', 5201],
	['DK', 'Hiper', 'speedtest.hiper.dk', 5201],
	['GB', 'Leaseweb', 'speedtest.lon1.uk.leaseweb.net', 5201],
	['GB', 'Clouvider', 'lon.speedtest.clouvider.net', 5200],
	['FR', 'Scaleway', 'ping.online.net', 5200],
	['FR', 'MilkyWan', 'speedtest.milkywan.fr', 9200],
	['CH', 'iWay', 'speedtest.iway.ch', 5201],
	['AT', 'Alwyzon', 'lg.vie.alwyzon.net', 5201],
	['IT', 'Aruba', 'it1.speedtest.aruba.it', 5201],
	['PT', 'NOS', 'lisboa.speedtest.net.zon.pt', 5201],
	['IS', 'Hostkey', 'spd-icsrv.hostkey.com', 5201],
	['US', 'iperf.express', 'nyc.iperf.express', 5201],
	['RU', 'Hostkey', 'speedtest.hostkey.ru', 5201],
	['RU', 'MTS', 'mskst.st.mtsws.net', 3333],
];

export const SERVERS: SpeedServer[] = ROWS.map(([, , host, port]) => ({ host, port }));

/** Для выпадающего списка: «Германия, Leaseweb»; значение — имя сервера. */
export function serverOptions(locale: string): { value: string; label: string }[] {
	const country = new Intl.DisplayNames([locale], { type: 'region' });
	return ROWS.map(([code, provider, host]) => ({ value: host, label: `${country.of(code)}, ${provider}` }));
}
