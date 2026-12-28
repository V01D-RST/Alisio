# 0001. Kernel híbrido, con los drivers fuera por defecto

Aceptada el 2026-12-28.

## Opciones

| Opción | A favor | En contra |
|---|---|---|
| Monolítico | Menos coste por operación | Un fallo de un driver tumba todo |
| Micronúcleo puro | Aislamiento máximo | También saca la caché de archivos y la memoria: más coste en el HP |
| **Híbrido** | Fallos de drivers contenidos, rutas críticas dentro | Exige disciplina para no ir metiendo cosas en el kernel |

## Decisión

- **Dentro del kernel:** memoria, planificador, IPC, permisos, interrupciones, IOMMU y caché de páginas.
- **Fuera, en procesos aislados con IOMMU:** NVMe, USB, red, audio, gráficos, ACPI y sistemas de archivos.
- Cada driver tiene un solo modo. No habrá versiones "dentro" y "fuera" del mismo driver.

## Motivo

La primera prioridad es no perder datos y la segunda, la estabilidad. En el HP cada cambio al kernel cuesta más por la
mitigación de Meltdown, así que la caché de páginas se queda dentro y los drivers trabajan con anillos (0003).

## Qué nos haría cambiar de idea

Que en el HP un driver externo cueste más de un 10 % de CPU adicional en una carga real. En ese caso entra ese
driver, con su propio ADR y la medición.
