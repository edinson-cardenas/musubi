import icon from "../../src-tauri/icons/icon-small.svg";

/** El icono 結, el mismo de la ventana y del ejecutable. */
export function Mark() {
  return <img className="mark" src={icon} alt="" draggable={false} />;
}

/** El logo completo, 結び con el nombre. Las letras toman el color del texto para leerse en los
    dos temas. Es el de `docs/imagenes/marca/logo-transparente.svg`. */
export function Logo() {
  return (
    <svg className="logo" viewBox="140 238 714 526" role="img" aria-label="Musubi" fill="none">
      <defs>
        <mask id="logo-crossing" maskUnits="userSpaceOnUse" x="0" y="0" width="1000" height="1000">
          <rect width="1000" height="1000" fill="#fff" />
          <path
            d="M 440 454 C 433 460, 428 466, 423 472 C 418 478, 413 484, 406 490"
            stroke="#000"
            strokeWidth="22"
            strokeLinecap="round"
          />
        </mask>
        <linearGradient
          id="logo-join"
          gradientUnits="userSpaceOnUse"
          x1="292"
          y1="442"
          x2="328"
          y2="472"
        >
          <stop offset="0%" stopColor="#D4AC4E" />
          <stop offset="100%" stopColor="#D9383A" />
        </linearGradient>
      </defs>
      <g stroke="#D4AC4E" strokeWidth="14" strokeLinecap="round" strokeLinejoin="round">
        {STROKES.map((d) => (
          <path key={d} d={d} />
        ))}
      </g>
      <g stroke="#D9383A" strokeWidth="14" strokeLinecap="round" strokeLinejoin="round">
        <path d="M 286 435 L 300 452 C 314 469, 338 486, 374 472" stroke="url(#logo-join)" />
        <path
          mask="url(#logo-crossing)"
          d="M 376 472 C 376 448, 404 448, 423 472 C 442 496, 470 496, 470 472"
        />
        <path d="M 470 472 C 470 448, 442 448, 423 472 C 404 496, 376 496, 376 472" />
      </g>
      <g stroke="currentColor" strokeWidth="6.8" strokeLinecap="square" strokeMiterlimit="6">
        {LETTERS.map((d) => (
          <path key={d} d={d} />
        ))}
      </g>
    </svg>
  );
}

const STROKES = [
  "M 252 268 L 204 342 C 188 366 160 356 164 333 C 168 312 192 315 208 338 L 243 392",
  "M 294 316 L 206 448",
  "M 174 454 C 210 450 250 443 284 436 C 305 426 308 394 290 392 C 272 390 272 418 286 435",
  "M 244 443 L 244 610",
  "M 202 496 Q 189 540 174 580",
  "M 284 494 Q 298 528 310 562",
  "M 423 263 L 423 414",
  "M 336 329 L 510 329",
  "M 342 414 L 504 414",
  "M 354 498 L 354 572 A 20 20 0 0 0 374 592 L 472 592 A 20 20 0 0 0 492 572 L 492 492 A 20 20 0 0 0 472 472",
  "M 472 472 L 467.2 472",
  "M 562 328 C 594 328 624 322 652 314 C 656 313 659 318 655 322 C 602 380 572 440 572 496 C 572 560 612 592 654 592 C 708 592 752 544 752 468 C 752 418 742 368 728 320 C 748 362 780 410 818 446",
  "M 768 286 L 795 329",
  "M 802 270 L 829 313",
];

const LETTERS = [
  "M 312 738 L 312 682 L 316 682 L 339 721 L 362 682 L 366 682 L 366 738",
  "M 404 682 L 404 717 A 21 21 0 0 0 446 717 L 446 682",
  "M 518 692 C 513 680 484 680 484 695 C 484 709 520 710 520 725 C 520 740 488 740 482 728",
  "M 556 682 L 556 717 A 21 21 0 0 0 598 717 L 598 682",
  "M 634 682 L 634 738 M 634 684 L 652 684 A 13 13 0 0 1 652 710 L 634 710 M 634 710 L 654 710 A 14 14 0 0 1 654 736 L 634 736",
  "M 688 682 L 688 738",
];
