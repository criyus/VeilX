# Security Policy

## Supported Versions

Yalnızca güncel sürüm güvenlik güncellemeleri ve hata düzeltmeleri alır.

| Version | Supported          |
| ------- | ------------------ |
| 0.3.x   | :white_check_mark: |
| < 0.3.0 | :x:                |

## Reporting a Vulnerability

VeilX içinde bir güvenlik açığı tespit ederseniz, bunu herkese açık bir **GitHub Issue** olarak paylaşmayın.

1. Depodaki **Security → Advisories → Report a vulnerability** sekmesi üzerinden (özel güvenlik bildirimi) raporu iletin.
2. Raporda şunlara yer verin:
   - Etkilenen VeilX sürümü ve Windows sürümü
   - Sorunu yeniden oluşturmak için adım adım açıklama
   - Varsa ekran görüntüsü, log veya kavram kanıtı (PoC)

Bildirimler genellikle **72 saat** içinde incelenir. Doğrulanan açıklar için yama yayınlanana kadar detayların gizli tutulması rica olunur.

## Scope & Known Behavior

- `Liquid` yüzey teması aktifken sonsuz ekran yakalama döngüsünü önlemek için Windows `WDA_EXCLUDEFROMCAPTURE` bayrağı kullanılır; bu bir güvenlik açığı değil, kasıtlı tasarım davranışıdır.
- İndirilen kurulum paketlerinin bütünlüğünü her zaman Release sayfasındaki `SHA256` özetleriyle doğrulayın.
