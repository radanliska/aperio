import { mount } from 'svelte';
import App from './App.svelte';
import './app.css';
import { theme } from './lib/theme.svelte';

theme.start();
void theme.loadServerDefault();

const target = document.getElementById('app');
if (!target) {
  throw new Error('Missing #app mount point');
}

export default mount(App, { target });
