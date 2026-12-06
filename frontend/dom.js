export function node(tag, className, value) {
  const element = document.createElement(tag);
  if (className) element.className = className;
  if (value !== undefined) element.textContent = value;
  return element;
}

export function text(element, value) {
  if (element.textContent !== value) element.textContent = value;
}
