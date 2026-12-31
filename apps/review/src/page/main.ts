import './app.css';
import { mount } from 'svelte';
import App from './App.svelte';
import { net, type Net } from './api';

const start = (secret: string, over: Net) => mount(App, { target: document.body, props: { secret, net: over } });
const secret = location.pathname.split('/')[1] ?? '';
if (import.meta.env.DEV && import.meta.env.MODE !== 'worker') void import('./stand-in').then(({ standIn }) => start('stand-in--------------', standIn(new URLSearchParams(location.search))));
else start(secret, net);
