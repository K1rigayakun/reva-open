import './app.css';
import { mount } from 'svelte';
import App from './App.svelte';

const target = document.getElementById('app');

if (!target) {
  throw new Error('Reva root mount element (#app) was not found in index.html');
}

const app = mount(App, { target });

export default app;
