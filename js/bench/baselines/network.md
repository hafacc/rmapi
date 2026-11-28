| operation | crossings | requests | store calls | other calls | wall | cpu |
|---|---|---|---|---|---|---|
| list 1400 items with metadata | 6 | 2802 | 0 | 0 | 14577 ms | 365 ms |
| list 5000 items with metadata | 12 | 10002 | 0 | 0 | 51205 ms | 859 ms |
| put a 5 MB pdf | 6 | 9 | 0 | 4 | 1276 ms | 36 ms |
| put a 50 MB pdf | 6 | 9 | 0 | 4 | 8871 ms | 101 ms |
| first sync of 1400 items | 31 | 4100 | 16 | 2 | 21294 ms | 431 ms |
| sync 20 renames of 1400 items | 5 | 44 | 0 | 23 | 655 ms | 34 ms |
