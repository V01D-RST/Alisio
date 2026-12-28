# 0002. La personalidad Linux es la base común de la compatibilidad

Aceptada el 2026-12-28.

## Opciones

| Opción | A favor | En contra |
|---|---|---|
| Portar cada programa a nuestra ABI | Todo nativo | Un puerto enorme por proyecto, para siempre |
| Emular Linux dentro del kernel | Rápido | Mete miles de reglas ajenas en la parte más delicada |
| **Traductor en espacio de usuario, con ayuda del kernel** | El kernel sigue limpio y un fallo solo afecta a ese programa | Cada llamada cuesta algo más |

## Decisión

- El kernel ofrece un "modo restringido": el programa Linux corre en él y sus llamadas pasan a nuestro traductor dentro
  del mismo hilo, sin cambiar de proceso. Es la idea de Starnix, de Fuchsia; no se usa su código.
- Python, Node.js, Java, LLVM, Mesa y Wine se ejecutan sobre esta base, con sus versiones de Linux.
- Las aplicaciones propias y el escritorio usan la ABI nativa.
- Consecuencia en las fases: la 7 se parte en 7a (consola), que pasa delante de la 5, y 7b (aplicaciones gráficas).

## Motivo

Un solo esfuerzo sirve para lenguajes, gráficos y Windows. No se usa código del kernel Linux: solo se implementa su
interfaz.

## Qué nos haría cambiar de idea

Que el coste medido en el HP sea excesivo. Entonces solo las llamadas más frecuentes pasarían al kernel.
