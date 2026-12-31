// Открытые серверы iperf3 — список 2.x.
import type { SpeedServer } from '$lib/api/speedtest';

/** `ports` — сколько портов подряд, начиная с `port`, слушает сервер (список iperf3serverlist.net, 31.12.2026);
 * перебирают не больше десяти. */
type Row = [country: string, provider: string, host: string, port: number, ports?: number];

const ROWS: Row[] = [
	['DE', 'Leaseweb', 'speedtest.fra1.de.leaseweb.net', 5201, 10],
	['DE', 'Clouvider', 'fra.speedtest.clouvider.net', 5200, 10],
	['DE', 'Wobcom', 'a209.speedtest.wobcom.de', 5201],
	['NL', 'Leaseweb', 'speedtest.ams1.nl.leaseweb.net', 5201, 10],
	['NL', 'Clouvider', 'ams.speedtest.clouvider.net', 5200, 10],
	['FI', 'Hostkey', 'spd-fisrv.hostkey.com', 5201, 9],
	['SE', 'Kamel', 'speedtest.kamel.network', 5201, 5],
	['DK', 'Hiper', 'speedtest.hiper.dk', 5201, 5],
	['GB', 'Leaseweb', 'speedtest.lon1.uk.leaseweb.net', 5202, 9],
	['GB', 'Clouvider', 'lon.speedtest.clouvider.net', 5200, 10],
	['FR', 'Scaleway', 'ping.online.net', 5200, 10],
	['FR', 'MilkyWan', 'speedtest.milkywan.fr', 9200, 10],
	['CH', 'iWay', 'speedtest.iway.ch', 5201],
	['AT', 'Alwyzon', 'lg.vie.alwyzon.net', 5201],
	['IT', 'Aruba', 'it1.speedtest.aruba.it', 5201],
	['PT', 'NOS', 'lisboa.speedtest.net.zon.pt', 5201],
	['IS', 'Hostkey', 'spd-icsrv.hostkey.com', 5201, 9],
	['US', 'iperf.express', 'nyc.iperf.express', 5201],
	['RU', 'Hostkey', 'speedtest.hostkey.ru', 5201],
	['RU', 'MTS', 'mskst.st.mtsws.net', 3333],
];

export const SERVERS: SpeedServer[] = ROWS.map(([, , host, port, ports = 1]) => ({ host, port, last: port + ports - 1 }));

/** Для выпадающего списка: «Германия, Leaseweb»; значение — имя сервера. */
export function serverOptions(locale: string): { value: string; label: string }[] {
	const country = new Intl.DisplayNames([locale], { type: 'region' });
	return ROWS.map(([code, provider, host]) => ({ value: host, label: `${country.of(code)}, ${provider}` }));
}
