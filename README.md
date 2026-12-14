# AllinOne (bản cá nhân)

Bản build cá nhân cho Windows của **kienlt90**, sửa đổi từ mã nguồn mở
[Zalux (`todo-laterx/zalux-r`)](https://github.com/todo-laterx/zalux-r), giấy phép **GNU GPL v3.0** (xem [LICENSE](LICENSE)).

## Thay đổi so với bản gốc
- Đổi tên hiển thị thành **AllinOne**, icon riêng, file chạy `allinone.exe`.
- Thư mục dữ liệu riêng `%APPDATA%\allinone.desktop`, mục khoá riêng trong Windows Credential Manager (không dùng chung với Zalux).
- AppUserModelID `kienlt90.allinone`, mutex 1-instance riêng, bộ cài Inno Setup riêng (AppId mới).
- Trình cập nhật trỏ về repo này (không tự tải bản Zalux gốc).
- Workflow build chạy tay cho Windows + macOS (`Actions → Build AllinOne (Windows + macOS) → Run workflow`).

Phần giao thức, mã hoá, lưu phiên giữ nguyên như bản gốc.

## Lưu ý
- Không liên kết với VNG / Zalo. Dùng ứng dụng bên thứ ba có thể khiến tài khoản Zalo bị hạn chế; người dùng tự chịu rủi ro.
- Bản dùng cá nhân, không phân phối công khai. Tên "Zalux" và logo gốc thuộc dự án Zalux (xem [TRADEMARK.md](TRADEMARK.md)).
