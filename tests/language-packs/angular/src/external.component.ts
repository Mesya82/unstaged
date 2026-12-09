import { Component } from '@angular/core';
import { reviewTitle } from '@review/title';

@Component({
  selector: 'review-external',
  templateUrl: './external.component.html',
})
export class ExternalComponent {
  readonly externalTitle = reviewTitle();
}
