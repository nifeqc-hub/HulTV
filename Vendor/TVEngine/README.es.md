# TVEngine (TVE)

[English](README.md) | [简体中文](README.zh-CN.md) | [日本語](README.ja.md) | **Español**

**TVEngine (TVE)** (`v0.1.34`) es un motor multiplataforma de reproducción de televisión en directo para **Apple TV (tvOS)** y **Android TV**.

TVEngine se distribuye bajo la **[Licencia MIT](LICENSE)** y **permite el uso comercial**. (La aplicación complementaria HulTV IPTV se publica por separado bajo una licencia no comercial.)

[Compilación e integración](BUILD.md) · [Third-party notices](THIRD-PARTY-NOTICES.txt)

---

## Funciones principales

- **Inicio rápido y cambio ágil de canales**: Diseñado específicamente para televisión en directo, con arranque ágil, cambio fluido entre canales y selección de múltiples pistas de audio.
- **Recuperación automática ante cortes**: Se recupera de forma fluida frente a fallos temporales de red, interrupciones de señal y transiciones entre programas o anuncios sin congelar la reproducción.
- **Reproducción por hardware y amplia compatibilidad**: Prioriza la reproducción por hardware nativa de cada televisor y añade respaldo automático por software en Android TV para formatos de emisión menos comunes.
- **Audio sincronizado para subtítulos en directo**: Entrega audio alineado en el tiempo antes de mostrar la imagen, permitiendo añadir subtítulos por voz y traducción en tiempo real sin perder la sincronización.
- **Estado y diagnóstico en tiempo real**: Proporciona resolución, tasa de fotogramas, tasa de bits, nivel de búfer e incidencias de señal para mostrar en pantalla o diagnosticar problemas.

---

## Dispositivos mínimos compatibles

| Plataforma | SO mínimo | Dispositivos compatibles |
| :--- | :--- | :--- |
| **Apple TV (tvOS)** | **tvOS 18.0+** | Apple TV HD (4.ª gen.) o Apple TV 4K (1.ª gen. o posterior) |
| **Android TV / Google TV** | **Android 5.0+** | Televisores y TV Box de 64 bits (`arm64-v8a`) y 32 bits (`armeabi-v7a`) con 1 GB+ de RAM |

---

## Licencia

- **TVEngine**: [Licencia MIT](LICENSE) — libre para uso personal, de código abierto y **comercial**.
- **FFmpeg (componente opcional de respaldo en Android TV)**: [LGPL-2.1](TVEngineAndroid/FFmpeg-LGPL-2.1-LICENSE.txt).
