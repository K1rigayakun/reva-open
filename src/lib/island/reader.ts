import { invoke } from '@tauri-apps/api/core';
import { tool, type Doc } from './tools';
import type { Format } from './document';

export type Reading = { doc: Doc; reference: Doc | null; format: Format; prompt: string };
export const readResult = () => invoke<Reading>('read_result');

export function opensReader(format: Format) {
  return ['summary','bars','pie','diagram','line','flow','timeline','table','compare','checks'].includes(format);
}

export function showResult(reading: Reading) {
  return tool<null>('show-result', { reading });
}

export function summaryRequest(prompt: string) {
  return /\b(?:ringkas(?:an|kan)?|rangkum(?:an|kan)?|simpulkan|ikhtisar)\b/i.test(prompt);
}

export function answerReading(text: string): Reading {
  return {
    format: 'text', prompt: '', reference: null,
    doc: {name:'Ringkasan',source:'REVA',text,rows:[],truncated:false}
  };
}
