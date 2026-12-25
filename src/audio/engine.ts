import { DjDeck, DjEngine as WebEngine } from '../../../cassett-iran/lib/dj/engine';
import type { DjSettings } from '@/lib/dj/settings';
import { watchCues } from '../dj/analysis';
import { watchStems } from '../dj/stem-state';
import { watchDesk } from './desk';
import { deckSteps } from './song';

/**
 * The web's own engine, over Rust's audio (web-audio.ts): every deck, mix and effect behaves as on
 * the web because it is the same code. Songs load in Rust, and the controller's moves are told
 * ahead so Rust acts on them itself (`desk.ts`).
 */
export * from '../../../cassett-iran/lib/dj/engine';

const deck = DjDeck.prototype as unknown as Record<string, any>;
Object.assign(deck, deckSteps(deck.source));

export class DjEngine extends WebEngine {
  constructor(settings: DjSettings) {
    super(settings);
    watchDesk(this); watchStems(this); watchCues(this);
    if ('__CASSETT_SELFTEST__' in window) Object.assign(window, { __CASSETT_ENGINE__: this });
  }
}
