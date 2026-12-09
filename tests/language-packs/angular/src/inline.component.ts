import { Component } from '@angular/core';

@Component({
  selector: 'review-inline',
  template: `
    <h1>🔎 {{ inlineTitle }}</h1>
  `,
})
export class InlineComponent {
  readonly inlineTitle = 'Review ready';
}
