;;; fpt.el --- minimal Flashpoint integration for Emacs
(defun fpt-find-file (query)
  "Run fpt over the current project root and open the selected file."
  (interactive "sFpt query: ")
  (let* ((default-directory (or (project-root (project-current)) default-directory))
         (cmd (if (string-empty-p query)
                  "fpt --list ."
                (format "printf '' | fpt --filter %s" (shell-quote-argument query))))
         (out (shell-command-to-string cmd))
         (files (split-string out "\n" t)))
    (if files
        (find-file (expand-file-name (car files)))
      (message "fpt: no matches"))))
(provide 'fpt)
