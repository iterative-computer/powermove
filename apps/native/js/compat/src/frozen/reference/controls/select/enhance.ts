// @ts-nocheck: v1 reference source, maintained here
// v1 swapped each <select> for a DOM trigger and hid the select with app CSS
// this realm doesn't load, so both showed ("Photos ⌄ Photos"). Here the select
// itself is the control: the page draws it as a native pop-up.
export const fancySelect = () => ({ update() {}, destroy() {} });
